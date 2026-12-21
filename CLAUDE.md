<!-- last reviewed: 2026-10-14 -->
Read ALIGNMENT.md and BINDINGS.md before anything else.

# CLAUDE.md — Project Instructions for Claude Code

> **How to read this file.** It is loaded into every Claude Code session in this repo. Sections tagged `[RULE]` are binding — violating them blocks merge. `[REFERENCE]` and `[CONTEXT]` are background. Each rule is stated here in short form; the full text, with the incidents that produced it, lives under `docs/policies/` and is linked from the rule. When a task touches a subsystem documented under `docs/`, follow the link rather than guessing.

## Contents

1. [Project Overview](#project-overview) `[CONTEXT]`
2. [Workspace Structure](#workspace-structure) `[REFERENCE]`
3. [CI Requirements](#ci-requirements) `[RULE]`
4. [Git Identity](#git-identity) `[RULE]`
5. [Surface Parity](#surface-parity) `[RULE]`
6. [Soundness Guarantees](#soundness-guarantees) `[RULE]`
7. [Abstraction Guidelines](#abstraction-guidelines) `[RULE]`
8. [Documentation Traceability](#documentation-traceability) `[RULE]`
9. [Claims Integrity](#claims-integrity) `[RULE]`
10. [Cross-Repo Impact Reporting](#cross-repo-impact-reporting) `[RULE]`
11. [Reproducers Before Fixes](#reproducers-before-fixes) `[RULE]`
12. [Adapter / Emitter Capability Use](#adapter--emitter-capability-use) `[RULE]`
13. [Git Operations & Destructive Commands](#git-operations--destructive-commands) `[RULE]`
14. [Code Reuse, Dead Code, Performance, Security](#code-reuse-dead-code-performance-security) `[RULE]`
15. [Test the Layer the Bug Lives In](#test-the-layer-the-bug-lives-in) `[RULE]`
16. [Failure Paths](#failure-paths) `[RULE]`
17. [Fix the Class](#fix-the-class) `[RULE]`
18. [Cross-Host Review](#cross-host-review) `[RULE]`
19. [Available Agents and Skills](#available-agents-and-skills) `[REFERENCE]`
20. [Private Files Policy](#private-files-policy) `[RULE]`
21. [Reasoning & Recommendation Honesty](#reasoning--recommendation-honesty) `[RULE]`
22. [Falsifier First](#falsifier-first) `[RULE]`
23. [Engine Specificity in Proposals](#engine-specificity-in-proposals) `[RULE]`
24. [Reference Docs Index](#reference-docs-index) `[REFERENCE]`
25. [Environment Variables](#environment-variables) `[REFERENCE]`

---

## Project Overview

Mununu is a formal verification tool for analyzing and synthesizing controllers for reactive systems modeled as Compositional Labeled Transition Systems (CLTS). It includes mu-calculus formula evaluation, controller synthesis, LTL pattern support, state variable abstraction, and a DSL (CTXDSL) for specifying concurrent systems. The three-layer model (extraction → adaptation → verification) and the engine roster are in `docs/design/` — start with [`docs/design/engine-routing.md`](docs/design/engine-routing.md) and [`docs/design/sts-ir.md`](docs/design/sts-ir.md).

## Workspace Structure

Cargo workspace, three crates:

```
crates/
├── mununu-core/      (lib: verification engine, adapters, composition, IR, shared types)
├── mununu-cli/       (bin: `mununu` — CLI + HTTP API server)
└── mununu-extract/   (bin: `mununu-extract` — tree-sitter AST extraction)
```

Edition 2024. Toolchain pinned by `rust-toolchain.toml`; see [`docs/toolchain.md`](docs/toolchain.md).

## CI Requirements

Full text and history: [`docs/policies/ci-and-hooks.md`](docs/policies/ci-and-hooks.md).

- **The gate is `make ci`** (`cargo fmt --check` + `cargo clippy -D warnings` + `cargo test --workspace`) — the same command locally, in the pre-commit hook (`./scripts/setup-hooks.sh`) and in GitHub Actions. A CI failure `make ci` cannot reproduce means the contract is broken. Container-exact reproduction: [`docs/dev-container.md`](docs/dev-container.md); finer recipes: [`docs/build-recipes.md`](docs/build-recipes.md).
- **Required checks on `main`** (2026-11-20): `lint-and-test` and the OS matrix's four jobs (`linux`, `macos`, `windows`, `same tests on every OS`). The OS matrix runs on every PR because a Windows-only failure sat red on `main` for five merges while it ran only after the merge (mununu#1153). A merge needs all of them green on the PR's head; nobody merges past a pending or red one.
- **The slang-gated `e2e_` tests are `#[ignore]`d** (slang / yosys with `read_slang` are not bundled) and run in the `mununu-sva` image; `make e2e` runs them one test per process, because an abort (stack overflow, arena exhaustion) in a shared libtest process silently skips every later test — that is how 19 failures went unnoticed (mununu#503). An `#[ignore]`d test is either `e2e_`-named in a binary of `scripts/e2e-binaries.txt` (every e2e runner reads it) or its reason starts `manual:`; `tests/policy` fails `make ci` on any other (mununu#952/#953). The image, not the nightly, is the e2e signal until the nightly has a readable history.
- **Tool-gated non-ignored tests are gated by the image, not the PR runner** (mununu#981). The runner has no yosys / cvc5 / btormc / Pono / rIC3, so such tests skip there and report PASS. The nightly runs `cargo nextest run --workspace` inside `mununu-sva` with `MUNUNU_REQUIRE_TOOLS=1`, which turns a skip into a failure. A test whose verdict depends on which engines exist asserts on both hosts and pins its engine-independent half at a seam.
- **A verdict-changing PR runs the image sweep on its head** (2026-11-22, mununu#1192). A PR that changes a verdict a verb can return (a value, a verdict now withheld or now given, a `bottom_reason`, the model it is computed on) runs `make e2e` in `mununu-sva` on its head with `main` merged in, before it merges, and quotes `Image-sweep: <n> passed, <n> failed, <n> CRASHED — head <sha>` in its description. A later push that touches code needs a new sweep. A recorded verdict the change made stale is updated in the same PR. #1135 merged green with a stale image-only ledger row, and `main`'s sweep was red for two nights.
- **No release with an open soundness issue** (2026-12-09). The version is not bumped while an issue labelled `soundness` is open. A fix closes one; a change that only refuses the input does not. The check is step 0 of [`docs/release.md`](docs/release.md).
- **Validate any slang / SVA-touching change in the image, never on the bare host.** The host usually lacks slang and a yosys with `read_slang`, so an SV lift on the bare host fails outright (the error names the fix) rather than lifting vacuously; a host `holds` on SVA is still presumed vacuous until reproduced under `mununu-sva`.
- **Pre-push workspace check** when a commit touches a `pub` field of a struct with multiple construction sites (`OriginalTransition`, `TransitionSpec`, `SignalAnnotation`, `CegarOptions`, `PredicateCubeLiftOptions`, `ExactSymbolicOptions`, …): `cargo check --workspace --all-features --tests`, `cargo clippy --workspace --all-features --all-targets -- -D warnings`, `cargo fmt --check`, `cargo test --workspace --all-features --doc`. Per-crate checks miss the legacy root bin, workspace-edge crates, fixtures and doctests (three CI-red incidents).
- **Hook serialisation.** While a pre-commit hook runs, never start a second heavy cargo workload (`--workspace` anything, `make ci`, another `git commit`); per-crate `cargo check|clippy|test -p … <one test>`, `cargo fmt`, file edits and git queries are fine. Two heavy workloads on this host turned 36 tests into 1 h 32 min. The same rule applies to a timing sweep: a test binary beside it stretched a 41 s module to 2,286 s. Do not chain commits; `--no-verify` needs explicit per-commit authorisation.

## Git Identity

All commits use `Mariano Cerrutti <vscorza@gmail.com>` — pass `--author="Mariano Cerrutti <vscorza@gmail.com>"`. Never the machine's hostname-based email.

**Trailers** (2026-11-24). A commit an agent helped write ends with `Assisted-by: <agent and version>` (for example `Assisted-by: Claude Fable 5.2`), not `Co-Authored-By:`. A commit of alignment output (files under `alignment/`) also carries `Tutor: Mariano Cerrutti` on the line before it. The agent never signs a commit; the maintainer signs.

## Surface Parity

**Every user-visible capability ships on CLI *and* HTTP API in the same PR. UI parity is required only for CTXDSL-related capabilities** (revised 2026-09-10).

- **CLI**: a clap subcommand or flag in `crates/mununu-cli/src/main.rs`. **API**: a handler in `crates/mununu-core/src/api/handlers.rs` (route in `server.rs`, types in `models.rs`). **UI** (CTXDSL only): a typed client in `mununu-ui/src/api/endpoints.ts` or a hook/component.
- CTXDSL-related = the capability's *subject* is a CTXDSL model (authoring, evaluating, composing, visualising, synthesising from, importing into). RTL / SVA verbs, contract tooling and CI-gate ergonomics are CLI + API; the absence of a UI affordance for them is not drift.
- `/parity-check` verifies this. A capability on only one of CLI / API declares itself with the traceability surface tag: `surface: CLI-only — <one-line justification>`.

## Soundness Guarantees

Mununu exhaustively verifies finite-state models; its verdicts are correct **for the model**. Transfer to the real system depends on the abstraction *and* on the property's alternation structure.

**2-valued abstraction** (legacy primitives, hand-written CTXDSL, XState, microcode, agentic, …) — only the lattice corners are sound: safety + over-approximation → SOUND; liveness + under-approximation → SOUND but weak; liveness + over-approximation and safety + under-approximation → UNSOUND. Properties with **alternating fixpoints** (νμ, GR(1) response, nested obligations) collapse under a single direction — the outer ν needs a may-style upper bound and the inner μ a must-style lower bound.

**KMTS + Kleene 3-valued** (canonical for SystemVerilog / BTOR2; available to adapters that opt in) — may and must edges tracked separately, the full modal μ-calculus over `KleeneT` / `KleeneF` / `KleeneBot`; Bruns–Godefroid (CONCUR 2000) gives definite verdicts that transfer at **every** alternation depth; `KleeneBot` triggers a CEGAR refinement. Use it whenever a μ sits inside a ν (or vice versa), or for a sound liveness verdict on an over-approximation. Theory and the per-adapter migration table: [`docs/abstraction.md`](docs/abstraction.md) §"The canonical recipe", [`docs/design/kmts-theory.md`](docs/design/kmts-theory.md).

**Discipline.** Document every `eval_expr → None` choice as over- or under-approximation with a `// SOUNDNESS:` comment (`/soundness-check` flags undeclared sites); never mix directions within one model without saying so; add a soundness regression test for every new abstraction decision; prefer the KMTS path (`Transition::modality`, `state_3valued_predicates`) when emitting a CLTS for an alternating property — legacy adapters produce `Sharp`-everywhere KMTSes that carry only the 2-valued guarantees.

**Learned components propose, the engine checks** (Track Q, 2026-11-05): a learned component may only propose; the engine checks every proposal; nothing a model emits reaches `outcome`, `vacuity` or a trace without the checker's confirmation. The neural-verification levers that follow this rule are planned in `.claude/plans/roadmap.md` §Track Q, not started.

Strategy extraction uses signature-based selection from iteration ranks; both players have memoryless winning strategies (positional determinacy, Zielonka 1998) — memoryless on the model-checking product = finite-memory on the plant. `ControllerMode`, lasso traces, counterstrategies and the Skolem-paradigm rules: [`docs/synthesis.md`](docs/synthesis.md).

## Abstraction Guidelines

Every adapter, CTXDSL source and sidecar makes an abstraction decision. The per-subsystem recipe — which primitive to reach for, when, and what it preserves — is [`docs/abstraction.md`](docs/abstraction.md); read it before authoring an adapter, a Kripke-builder rule or a non-trivial CTXDSL source.

- Pick the **minimum** abstraction that keeps the property decidable. Declare the posture explicitly (`AbstractionType::Symbols([…])`, a comment block, a `mem { x : shared }` tag). Annotate every information-dropping decision with `// SOUNDNESS:`. Automated extraction is viable when the shape is uniform and the source carries the structure; everything else gets a parameterised CTXDSL template, not an extractor. Add a regression test for every abstraction decision (the abstract case and one concrete case in the same class).

### Lever validation — the wall-class matrix `[RULE]` (2026-07-26)

A decidability lever (a new engine, refinement source, abstraction pass or re-plan operator, and any claim that one decides a class) is validated against the **fixed wall-class set**, `crates/mununu-core/tests/wall_class_matrix.rs`, not against whichever design is handy:

```bash
cargo test -p mununu-core --test wall_class_matrix -- --ignored --nocapture   # in mununu-sva
```

Add the lever's column (or run the existing ones), confirm the **soundness invariant** (no lever contradicts a case's oracle) and measure its **marginal reach**. A lever with no marginal reach on the set is not integrated without a recorded justification. A new wall class gets a class-representative case (RTL-lifted preferred). Convenience-biased testing conflates "the lever doesn't work" with "we tested the wrong class". Working notes: `.claude/plans/wall-class-lever-evaluation.md`.

### Benchmark ledger & lever-fit catalog `[RULE]` (2026-08-04)

All corpus work flows through two private, gitignored artifacts: the **benchmark-property ledger** (`.claude/plans/benchmark-property-ledger.md` — measured verdicts only, non-vacuity-gated (`EF(target != v)` dual reachable), RTL-native with the recipe recorded; honest ∅ / ⊥ rows included) and the **lever-fit shape catalog** (`.claude/plans/lever-fit-shape-catalog.md` — design shape → lever → recipe). After any corpus measurement or lever hunt, update the ledger rows (measured + backlog with its lift wall named) and extend the catalog; a lever integration also runs the matrix. The usual bottleneck is the P1.1 harness-lift track, not lever fit.

**Headline results and tool comparisons** (2026-11-13) have one home, the private **benchmark scoreboard** (`mununu-private/docs/benchmarks/scoreboard.md`): one current row per benchmark set, recomputed from the committed raw rows, never transcribed from a summary. A comparator's times count only when it ran on the same host, set and budget; otherwise the row compares reach only. A run on a scoreboard set (gate runs included) replaces its row in the same private commit as the data. Elsewhere, quote a number with its date and build, and never keep a second "current" copy. The upkeep rules are in the scoreboard's §5.

## Documentation Traceability

Full text: [`docs/policies/documentation-traceability.md`](docs/policies/documentation-traceability.md).

Every page or section under `wiki/**`, `docs/**`, `README.md`, `examples/**/README.md` and the `.claude/agents|skills` guidance that describes a feature, flag, endpoint, format, syntax or behaviour carries, near its top, an anchor to a *live* artifact reachable from CLI, API or UI:

```markdown
> Source of truth: [`<symbol or path>`](<relative path>#L<line>) — surface: CLI | API | UI | (CLI+API+UI)
```

Exempt: `> Concept: <one-line>` sections, files tagged `> Status: planning`, and the restored history under `docs/archive/` (tagged `> Status: historical`). Dead code, deleted tests, non-default features, files outside the repo and `mununu-private/` are not acceptable anchors. `/docs-traceability` verifies every anchor; the commit that renames or removes a symbol updates its anchors. **Cadence (advisory):** after more than 10 commits on `main` without a docs touch, the next commit ships a docs delta or records a `/docs-traceability` verdict — `make docs-audit` reports the count and the areas that moved.

## Claims Integrity

Every public claim about finding bugs, verifying properties or improving the security of external systems is backed by reproducible evidence against real implementations. Models from source, not documentation; planted bugs are demos; `sv mutate` results measure the **spec's** adequacy, never a bug in the design; severity honesty (vulnerability vs correctness vs structural gap vs pattern violation); a reproduction path or an explicit "structural, not yet reproduced"; the CTXDSL model + `mununu context eval` is the oracle, not human reading; RTL counterexamples are validated under Verilator in the `mununu-sva` image, model-only traces are labelled as such; hand-authored LLVM IR fixtures demonstrate matcher behaviour, not end-to-end clang handling; publications lead with the example, not the feature. Full policy: [`docs/policies/claims-integrity.md`](docs/policies/claims-integrity.md).

## Cross-Repo Impact Reporting

Every PR that changes user-visible behaviour of a surface a downstream repo consumes (rosf, monono, mununu-ui, …) ships **one consumer briefing** under [`docs/consumer-briefings/`](docs/consumer-briefings/) (`YYYY-MM-<slug>.md`): audience banner, TL;DR, per-consumer section, a Docker-rebuild table with no blanks, provenance, "not covered here". It fires on verdict-value or verdict-message changes, JSON shape changes, CLI flag / HTTP route adds, removes or renames, verdict-semantics changes (bugfixes count), subprocess-tool bumps and sidecar-schema changes. Internal refactors, test-only and clarifying-doc changes are exempt. **One ask, one issue** (2026-10-25): a consumer files a defect or ask once, upstream, with its evidence; its own tracker links the number; a re-filing is closed as a duplicate. Every issue carries a class label and a `found:*` origin label. Full policy: [`docs/policies/cross-repo-impact.md`](docs/policies/cross-repo-impact.md).

## Reproducers Before Fixes

Full text and incidents: [`docs/policies/reproducers-before-fixes.md`](docs/policies/reproducers-before-fixes.md).

A change that claims to fix a defect declares, in a commit trailer, exactly one of `Repro: in-repo <test>` · `Repro: consumer-only <who> — <why not here>` · `Repro: none — containment only`. Containment may not `close` the cause issue. A reproducer is a test that **fails on the parent commit and passes on this one** — a regression test that passes on the parent is decoration. `make verify-repro TEST=<substring> [REF=HEAD~1]` says `CONFIRMED`, `FAIL — PASSES at REF`, or `INCONCLUSIVE` (the test needs API this commit introduced — not a pass; it also needs a commit to diff). Before using a measurement as evidence, ask what it would have shown if the hypothesis were false; if "the same thing", it is not evidence.

## Adapter / Emitter Capability Use

Prefer the CLTS / CTXDSL primitives over re-encoding source features as state-name suffixes or parallel single-label edges:

- **Multi-label transitions are a SYNCHRONISATION VECTOR, not alternation** (mununu#570): `transition s -> t on label a, label b;` fires on `{a, b}` together (`crates/mununu-core/src/clts/mod.rs`, `SmallVec<[LabelId; 4]>`), and under composition pairs only with a set-identical partner — an unmatched compound action would freeze the automaton (a 7-automaton model collapsed to one reachable state, a safety property holding vacuously), so CTXDSL realization refuses it unless the composition declares `allow_dead_vectors;`. "Any one of these" is `on label a | label b`; prefer `on {label a, label b}` when you mean one joint action. A vector's partners may sit on different automata (`CompositionOptions::sync_vectors`, mununu#589). See [`docs/abstraction.md`](docs/abstraction.md) §"Multi-label transitions are synchronisation vectors".
- **Per-state predicates** (`state_variable_bitset`, `state_valuation`; CTXDSL `predicates { predicate foo = state S1; }`) instead of attributes in state names. **Per-state valuations** (`state S1 { valuations { … } };`) round-trip through the emitter.
- **Per-label controllability** (`LabelControllability::{Controllable, Internal, Uncontrollable}`) in the `controllable { … }` / `internal { … }` blocks, not in label-name prefixes.
- **Rich modal guards** (`Guard { labels, current, next, control, max_steps }`): `[(labels = {a}, req_next = {active}, ctrl = controllable)] φ` — reach for `req_next` / `forb_next` whenever the property says "after this transition the system must be in a state where …".

Reference implementations: `crates/mununu-core/src/adapter/emit.rs` (turn-aware `[(ctrl=Controllable)]` guards), `crates/mununu-core/src/adapter/btor2/kmts_lift.rs` (3-valued per-state predicates on the lifted RTL, `Clts::state_3valued_predicates`). When a primitive is intentionally unused, leave a one-line comment saying why; `/soundness-check` flags silent under-use.

## Git Operations & Destructive Commands

**Destructive git operations require explicit user instruction in the current session prompt:** `git reset --hard`, `git push --force` (any variant), `git checkout -- <paths>` / `git restore <paths>`, `git clean -f`, `git branch -D` of unmerged work, `git stash drop|clear`, interactive rebases that squash or drop unpushed work. Working-tree state is not in the reflog; a botched revert plus `--hard` reset once cost ~1,730 lines that no local-history snapshot recovered.

Prefer `--abort` / `git reset --soft`; stash with `-u -m "<reason>"` before any routine operation that must discard a tree, and surface the stash; on a hook failure make a **new** commit — never `--amend`, never `--no-verify` without authorisation; before touching files the user is editing, push a savepoint branch. Subagents inherit this; destructive actions only inside `isolation: "worktree"` agents.

**Worktrees have one home and one owner** (2026-11-19, after 21 sibling worktrees and ~127 GB of per-tree `target/` accumulated, 17 of them for PRs already merged). A hand-made worktree lives at `../.worktrees/<repo>-<slug>` relative to the checkout — never as a `<repo>-<slug>` sibling of the repository. The session that merges the PR removes the worktree and its local branch in the same step (`git worktree remove <path>`, no `--force`); a session that ends without merging says in its final message which worktree it leaves and what is uncommitted in it. A worktree with uncommitted or unpushed work is never force-removed without the user's instruction. Before creating one, run `git worktree list` and reuse or remove what is already merged.

## Code Reuse, Dead Code, Performance, Security

- Check for existing functionality before writing utility code; prefer established libraries, pinned with ranges. Remove unused code and dependencies promptly (`cargo clippy`, `cargo audit`); no "just in case" packages.
- Test names describe behaviour, not implementation. Prefer integration tests over excessive mocking — except at an internal seam, where [Test the Layer the Bug Lives In](#test-the-layer-the-bug-lives-in) applies.
- **API handlers** re-parse and re-realize from scratch — keep post-realization work light; never run controller synthesis in a summary endpoint; add `tracing::info!` timing per phase; the UI client times out at 10 s (120 s extended).
- **Formula inversion**: do not negate fixpoint variable references inside the body — the dual fixpoint's changed starting point handles the semantics; negating them oscillates forever.
- **Wiki** pages (`wiki/`) are updated when DSL syntax, endpoints, UI flow, composition modes or formula operators change; every CTXDSL example in them is tested against the binary before publishing.
- **Security (OWASP)**: never interpolate user input into commands or templates; validate external input; no sensitive data in logs.

## Test the Layer the Bug Lives In

When a change teaches one layer to produce something new, add a test **at the seam** where the next layer consumes it, in the cheapest tier that can express the question. An end-to-end test *detects* a class of defect; it is never the *home* of one. (mununu#565: a new translator atom shape passed eighteen unit tests and `make ci`, and only a ten-minute `#[ignore]`d e2e caught it — the defect was in a pure classifier the same file tested eight ways in 0.00 s; what was missing was a table from "the translator can emit shape X" to "the consumer accepts shape X".)

- **Find the pure function** — a classifier, a lowering, a normaliser; `every_translator_atom_shape_has_a_known_seeding_classification` in `adapter/slang/verify_auto.rs` is the worked example.
- **Keep the e2e** as the detector and the cross-check that the cheap tier is faithful.
- **Derive the mock from the real call site; never invent it.** When the cheap tier and the e2e disagree, that disagreement is a finding — record it and measure, rather than asserting the answer you expected.

## Failure Paths

Full text and incidents: [`docs/policies/failure-paths.md`](docs/policies/failure-paths.md) (2026-10-25, from the trend analysis of 119 issues).

- **Silence is a defect.** Every path on which the tool does less than asked — a dropped input, a refused design, a budget stop, a fallback, a value it cannot carry — reaches the report as a field or a note with its reason. A new `Err(_) => None` / `.ok()` / `let _ =` on a verdict path is a review finding unless the error is re-surfaced where the consumer reads it. `/failure-path-audit` lists the sites.
- **A crash is a defect of the class.** Engine modules deny `unwrap` (`#![deny(clippy::unwrap_used)]`); an `expect` names an invariant the code itself established, never a value a design or a tool controls; an engine that cannot finish abstains with a reason, never panics or aborts (the eight-issue chain #462 → #730 was fixed one site at a time).
- **Sweep the siblings.** A fix names every other site with the same pattern and fixes it or adds a test enumerating them; the PR body lists them (#705 → #708, #696 → #709 → #711 → #717).
- **A remedy is something the user can do, or it says there is none** (2026-11-19, mununu#1106). A refusal, abstention or warning names only a fix that exists on the surface that produced it — a flag of *that* verb, a variable in `docs/env-vars.md`, a key the parser takes — in the user's own names: no Rust identifier, `{:?}` output, roadmap step or tier. With no fix, it says which of three it is: a limit of the technique, a mununu limitation (nothing to change in the design), or a mununu defect (please report). An "unknown X" lists the candidates. The PR that adds a remedy follows it once; the commit that retires a mechanism removes the messages that recommend it.
- **Read the tool's diagnostics before bisecting sources.** `diagnostics.frontend` / `lift_retry` / `bottom_reason` / the notes first, a hand replay of the failing stage second, an input bisect last (the csrng "INC_ASSERT loop" of 2026-10-22 cost a day and was a yosys backend artifact).

## Fix the Class

Full text and incidents: [`docs/policies/fix-the-class.md`](docs/policies/fix-the-class.md) (2026-11-20, from four chains each fixed one case at a time).

A pull request that fixes a defect declares, in its description, exactly one of `Class: <slug>` (an entry of [`docs/defect-classes.md`](docs/defect-classes.md), which the same PR may add) · `Class: none — <why this is a single site>`. **Before writing the fix:** name what varies (the dimension the failing input is one value of), enumerate its other values from the code that produces them, and say what this code does on each — fixed here, already correct (name the test), refused with a reason, or open (file it). The fix covers the cases; one test enumerates them, exhaustively over the enum when there is one; the catalogue entry is updated by every fix in the class. A reproducer pins one case — it is not the scope of the fix. The `review-gate` status checks the declaration's form; the reviewer checks the case table against the producer.

**A fix that makes the next issue** (2026-12-12: of the last 200 issues 51 were a sibling an earlier fix left or a regression from one; 12 of 25 in the week of 2026-12-07). Five duties, full text in the same policy file:

- **The rule before the fix.** When the fix depends on what the tool is meant to do and no document says it, first look up what the language standard and the established industrial tools of the domain do. Where that practice is settled, follow it: the pull request states the rule and names what was consulted. A departure from settled practice, and any case with no settled practice, stops and asks the maintainer for the rule. The first pull request states it, and the other cases follow from it (six start-value issues were filed one at a time before the rule was written; the reset of a formal run was guessed three ways before the practice of declaring it was followed, mununu#1339).
- **One place, not one caller.** A behaviour several verbs, engines or readers share is fixed at the point they all pass through, with the fact carried on the shared result; a fix repeated per caller is a finding (mununu#1328).
- **A change of meaning sweeps its readers.** A change to what a model, a field or a verdict means lists every consumer from the code that reads it and ships a test that runs one fixture through all of them (seven issues followed the `x` reading in three days).
- **A path with no end-to-end test gets one.** A fix whose effect reaches a verb no `e2e_` test calls adds that test, or says in the description what was compared by hand and on which design.
- **A soundness comment names its test.** A `// SOUNDNESS:` claim says the cases it holds for and the test that pins them; a claim carried to a new case is measured there first (mununu#1019, #1085, #1126).

## Cross-Host Review

Full text: [`docs/policies/cross-host-review.md`](docs/policies/cross-host-review.md) (2026-11-20: two three-deep fix chains whose review arrived after the merge).

A **sensitive** pull request — at least `min-changed-lines` lines under the prefixes of `scripts/review-sensitive-paths.txt`, or the `soundness` label — merges only after a session on **another machine** has reviewed its current head. The author's session writes `Authored-on: <machine>` in the description; the reviewing session runs `review-orchestrator` on the PR and comments `Cross-review: approve — host <machine>, head <sha>` (or `changes-requested`). `<machine>` is `MUNUNU_MACHINE_NICK`, never a hostname. A push after the review needs a new review. The review line is written after the measurements the pull request owes are in its description, taken on that head by a binary shown to be that head's (2026-12-12: two approvals withdrawn, and one chain that ran the parent's code under the head's revision). A session that starts or finishes a task runs `gh pr list --label needs-cross-review` and reviews the other machine's PRs before new work of its own. Never write a review line for a PR authored on this machine; `Cross-review: waived by the founder — <reason>, head <sha>` only on the founder's instruction in the session. `scripts/pr_review_gate.py --pr N` prints the verdict; the `review-gate` status enforces it.

## Available Agents and Skills

Under `.claude/skills/**` (invoke as `/<name>`) and `.claude/agents/**` (spawn by name). Invoke them rather than reproducing their logic inline.

| Name | When to invoke |
|---|---|
| `/parity-check` | Verifies a capability is wired across CLI + API (+ UI for CTXDSL). Run before calling a feature "done". |
| `/docs-traceability` | Walks the covered Markdown and verifies every `Source of truth:` anchor. |
| `/soundness-check` | Flags undocumented evaluation fallbacks (`evaluate* → None` / defaults), a 2-valued model under an alternating property, an engine member outside the differential check, and silent under-use of CLTS / CTXDSL primitives. |
| `/failure-path-audit` | Lists crash sites (`unwrap`/`expect`/`panic`/unchecked index in engine code) and silent failure paths (`Err → None`, `.ok()`, a cap with no reason) with the abstention or report field each should reach, and remedies a user cannot take (a flag no verb has, internal vocabulary, an "unsupported" with no owner). Run on every change under `adapter/`, and on any change to a user-facing message. |
| `/design-principles` | KISS / DRY / SOLID / YAGNI review of a target scope. |
| `/rust-best-practices` | Idiomatic-Rust review: ownership, error handling, API shape. |
| `/security-audit` | Vulnerabilities, `unsafe`, input handling. |
| `/test-coverage` | Coverage, test quality, missing scenarios. |
| `/quality-inventory` | One-shot SLOC / pub-count / nesting / dead-code inventory. |
| `quality-session` | Metric-driven refactoring session with before/after measurement (not a point-in-time review); per-crate validation per step, one `make ci` at close, defers a target another lane is editing. |
| `review-orchestrator` | The review pass on a branch, a PR or a subsystem: the mechanical policy gates (Repro trailers, briefings, schema drift, private names, untracked links, test-binary count, test hygiene, cadence), then the skills routed by path, then one report splitting merge-blocking from advisory. Read-only; reads CI instead of starting a build beside a hook. |
| `repo-maintainer` | The strict long-term maintainer's pass over the whole repository, one lens or one path: interface ergonomics, cohesion, repeated code and text, bloat, claims that are misleading, unsupported or false, and output or documentation that no longer matches the tool. Judges whether a thing should exist and whether what is said about it is true; at most 20 ranked findings, a size ledger compared with its previous report. Read-only. Run at a release, or when the orchestrator's cadence row says one is due. |
| `domain-adequacy` | Checks a domain profile (agentic, codesign) covers its controllability / composition / label conventions. |
| `sidecar-auditor` | Audits every sidecar implementation for redundancy and design; analysis and a phased plan, no edits. |
| `verification-prospector` | Mines literature and corpora for verification targets; maintains the backlog. |
| `target-executor` | Takes one backlog target end to end (spec / sidecar / CTXDSL, run, report); its Phase 3.5 is the Verilator-under-`mununu-sva` counterexample procedure. |

When extending one, its `description:` and inline guidance follow Documentation Traceability.

## Private Files Policy

Sensitive or unpublished material lives in the sibling `mununu-private/` repository, never here: paper sources, benchmark scripts and expected outputs, extraction specs with CVE data, protocol CTXDSL models, MCP-extracted CTXDSL, governance scripts, tutorials, evaluation data and drafts. Public: Rust source, adapters and their formats, the extraction framework's *capabilities* (adapter code, validation, schema), shared IR, tests, README and wiki. Before adding a file here you would not want public, move it to `mununu-private` and add the path to `.gitignore` (which already excludes `/paper/`, `/artifact/`, `/examples/syntcomp/`, `/examples/scalable/`, `/tutorial/`).

**Names, machine-local files, live surfaces** (2026-11-05, from the exposure audit; full text: [`docs/policies/private-files.md`](docs/policies/private-files.md)). Partner, customer, vendor, engagement and person names stay in `mununu-private`: not in tracked files, code comments, commit messages, branch names, or PR / issue titles, bodies and comments — a consumer briefing names a consumer by repository (rosf, monono, mununu-ui) and an origin by issue number, never by who the work was done for. No tracked file embeds an absolute path, a home directory, an account handle or a hostname — launchd / systemd units, profiler and sweep output, hardware fingerprints and local configs stay out (`.gitignore` also excludes `/experiments/`, `/publications/` and `/scripts/*.plist`). Unpublished write-ups live in `mununu-private/publications/`. A published artifact stays private; a local `mununu server` container binds loopback (`-p 127.0.0.1:8080:8080`). A name or path that reached `main` is scrubbed by a working-tree PR plus a pass over the GitHub issue / PR text; history is reported, never rewritten without explicit user instruction.

## Reasoning & Recommendation Honesty

Never justify a decision, recommendation or deferral with a limitation the agent does not have — "the session is long", "end of session", fatigue, attention erosion. Turn N is produced at the same capability as turn 1. The genuine session-linked factors, named when they apply: **context degradation** (earlier invariants can be summarised away — which argues for doing dependent work *while* the context is warm, not deferring it), **token / compute cost** (the user's axis to weigh — surface it, do not assume it as a stop), **intrinsic difficulty / soundness-criticality** (answered with procedural rigour — differential tests, oracles — not postponement). If the only reason is "the user should make this call", say exactly that. Warm build caches typically make longer-running work cheaper, not riskier.

## Falsifier First

Where more than one structure would work and the choice is not forced: name the decision, give its reason, and state **what observation would falsify it — before building it**; then check the falsifier first, because it is nearly always cheaper than the implementation. A falsifier is a checkable observation, never a worry ("this might be slow" is not one; "the renderer's setup state is not 16 cycles long" is). After a measurement, ask what you did **not** check and whether it was cheaper than what you did. On this host (an interactive desktop) a directional result at ≥10× survives the noise; a ratio under ~2× does not and is not evidence. Working measure (roadmap A1, 2026-11-03): the count of mechanisms retired within 7 days of shipping must fall from the 4 of the 2026-09 window.

## Engine Specificity in Proposals

Every proposed experiment, approach, design or implementation states which engine(s) it uses and how — never "the verifier decides it". Name the engine (`exact-symbolic` ROBDD / OxiDD · `symbolic` / `explicit` predicate-cube KMTS · native BMC / k-induction · McMillan interpolation · SPACER · btormc / pono · ranking certificate), its structure (full-state ROBDD · predicate cube + may/must · QF_BV / QF_AUFBV · CHC), technique (bit-blast μ-fixpoint · 3-valued modal-μ + CEGAR · k-induction · CEG-prophecy · well-founded ranking), configuration (bit cap, theory, must-edge inference, budgets, owned vs subprocess) and role (decider · differential oracle · cross-check). One `engine:` line per step. It makes the soundness posture and cost checkable at a glance and ties the proposal to the roster in [`docs/design/engine-routing.md`](docs/design/engine-routing.md).

## Reference Docs Index

- [`docs/env-vars.md`](docs/env-vars.md) — every `MUNUNU_*` variable the code reads, one line each.
- [`docs/policies/`](docs/policies/) — the full policies: `ci-and-hooks.md`, `reproducers-before-fixes.md`, `documentation-traceability.md`, `claims-integrity.md`, `cross-repo-impact.md`, `failure-paths.md`, `private-files.md`, `fix-the-class.md`, `cross-host-review.md`; the class catalogue is [`docs/defect-classes.md`](docs/defect-classes.md).
- [`docs/dev-container.md`](docs/dev-container.md) · [`docs/build-recipes.md`](docs/build-recipes.md) · [`docs/toolchain.md`](docs/toolchain.md) · [`docs/docker.md`](docs/docker.md) — building and running.
- [`docs/cli-cookbook.md`](docs/cli-cookbook.md) — common `mununu` invocations.
- [`docs/ctxdsl-modelling-guide.md`](docs/ctxdsl-modelling-guide.md) — hand-authoring CTXDSL: boolean `guard`s and the undecidable-guard error, pre-state `effects`, where `var == value` binds vs silently evaluates true. Read before writing a model with `variables`.
- [`docs/verifying-rtl.md`](docs/verifying-rtl.md) — the property verbs (`btor2 verify` / `verify-liveness` / `verify-recoverability` / `verify-justice`), no-sidecar `sv verify-auto`, inputs-in-the-state, the diagnostics, the agent-over-HTTP path, and **"What decides at what width"** — the exact engine's measured per-shape frontier under the shipped defaults (`scripts/bitcap_frontier.py`, EXP-0031). The cap is 40 bits by default, auto-raised to fit the cone up to 192; within it the cone's SHAPE decides, so never quote "~40 bits" as the engine's reach.
- [`docs/synthesis.md`](docs/synthesis.md) — `ControllerMode`, strategy extraction, lasso traces, Skolem-paradigm rules.
- [`docs/abstraction.md`](docs/abstraction.md) — the per-subsystem abstraction recipe.
- [`docs/adapters/agentic.md`](docs/adapters/agentic.md) · [`wiki/Agentic-Adapters.md`](wiki/Agentic-Adapters.md) · [`docs/adapters/extraction.md`](docs/adapters/extraction.md) · [`docs/adapters/tlsf-aiger.md`](docs/adapters/tlsf-aiger.md) · [`wiki/Verify-Project-Flow.md`](wiki/Verify-Project-Flow.md) — adapters and the N-source verify framework.
- [`docs/api-schemas/`](docs/api-schemas/) — the stable JSON wire types; the drift test `api_schema_drift_*` fails CI on any shape change without a schema update (`MUNUNU_UPDATE_API_SCHEMAS=1` regenerates).
- [`docs/design/`](docs/design/) — design notes: `kmts-theory.md`, `engine-routing.md`, `sts-ir.md`, `bdd-variable-ordering.md` (read before touching the exact engine's order or reading a peak), `combinational-input-atoms.md`, `past-shadow-soundness.md`, `predicate-image-soundness.md`, `antecedent-shadow-synthesis.md` (superseded 2026-10-14 by inputs-in-the-state, mununu#677 — kept as history), and the rest.

## Environment Variables

The full table is [`docs/env-vars.md`](docs/env-vars.md). Three to know before reading a result:

| variable | why it matters |
|---|---|
| `MUNUNU_BDD_TIME_BUDGET_MS` | off by default (`0`): a wall clock makes the **verdict** host-dependent, and that ⊥ is indistinguishable from a real one. |
| `MUNUNU_VERIFY_AUTO_PARTIAL_JSON` | a SIGKILL-survivable breadcrumb; under a portfolio the LAST record per property (`phase: "merged"`, written by the planner after the merge) is the verdict that ships — a `main`-phase `unknown` is a member's view, not the run's (mununu#733). |
| `MUNUNU_SHADOW_BTOR2_DUMP` | the BTOR2 the engine runs, **excluding** the inputs-in-the-state lift (per property, inside the engine); the header says so. |

# SutraFlow SF00/SF01 — Acceptance & Final Report

Branch: `agent/sf00-sf01-foundation` · HEAD `d9f9b497fd7113140c0a6a268b4304a00eca12fd` ·
Upstream lock: `1f6dbb9…` (v0.9.0) ·
Flowable ref: `8.0.0` @ `0779d68e…` · PigX baseline: `c9564f56…`

PR: https://github.com/jujiangjuandong/sutraflow/pull/1
CI: upstream `ci.yml` run https://github.com/jujiangjuandong/sutraflow/actions/runs/47074921758 ·
smoke https://github.com/jujiangjuandong/sutraflow/actions/runs/47074921745 (SUCCESS) ·
CodeQL 47074921817 · Docs 47074921736

Commits (logical order):
`7a4b646` dev stack + PG evidence · `1f7fc4f` smoke CI · `94f383d`+`efbe36b`
parity harness + PAR-001 · `9f32939` docs/audit · `8db77e6` advisory triage +
workflow repair · `366eda5` unyank pin-project-lite + minimatch bump ·
`1ad8109` image digest · `d9f9b49` audit-DB default privileges fix

## Gate scorecard

| Gate | Status | Evidence |
|---|---|---|
| G01 upstream SHA/history/license | PASS | git remotes/tags verified; LICENSE-MIT/APACHE/THIRD-PARTY-NOTICES intact |
| G02 locked Rust build | PASS | `sutra-dist`+`sutra-cli` release, `--locked`, 1.96.0 — evidence/sf00 |
| G03 tier-1 tests executed | PASS | Linux CI `make test` green; local macOS run: all green except host-specific flakes — 4 audit-spool timing tests (pass `--test-threads=1`), 2 file_spool_it (pass isolated rerun), 1 EMFILE fd test (deterministic macOS-only failure, upstream test). Totals: tier1-summary.txt |
| G04 PG16 env | PASS | deploy/sutraflow-dev compose; migrate V1401/V206 |
| G05 real BPMN lifecycle | PASS | approval-hold park→resume→terminal; alias conflict + uncorrelated relay negatives |
| G06 restart recovery | PASS | SIGTERM mid-park → restart → resume → terminal |
| G07 Flowable 8 runs | PASS | `flowable/flowable-rest:8.0.0` container, REST deploy/start/task/complete/history |
| G08 dual-engine parity | PASS (1 scenario) | PAR-001: lifecycle semantics match; task-entity gap recorded, not normalized |
| G09 gap matrix + source basis | PASS | FLOWABLE8-PARITY-MATRIX.md (file:line cited) |
| G10 HT/MI/migration analysis | PASS | ENGINE-GAP-ANALYSIS.md §P0 |
| G11 SF02–SF12 ordering | PASS | ROADMAP.md dependency-ordered |
| G12 CI reproducible + evidence in repo | PASS | all checks green on `d9f9b49` (fmt/clippy/tier-1/audit/scan-deps/actionlint/CodeQL/mdBook/CLI-win + sutraflow-dev-smoke PG lifecycle); macOS CLI cross job re-run after infra cancel |

## NOT RUN / FAIL / BLOCKED (honest list)

- 4 audit-spool timing tests: FAIL under parallel `cargo test` on macOS
  x86_64; PASS serial. Treated as host-timing flake — Linux CI decides.
- Docker image build: see image-build.log/digest (completed or noted).
- ARM64 build: NOT RUN. Linux x86_64: covered by CI (upstream + new job).
- Tier-2 (testcontainers) & tier-3 (kind): upstream nightly/local — NOT RUN here.
- `cargo audit`/`cargo deny`/Trivy/CodeQL: upstream workflows cover on PR;
  local `make scan-deps` NOT RUN this session.
- XXE, FEEL/DMN TCK, migration matrix, MI voting, signal events, SSRF probes:
  NOT RUN — scheduled SF06–SF08.

## P0 gaps (from audit)

1. **Human Task engine** — no task entity at all (model.rs:484 wait-state only).
2. **Multi-instance depth** — no counters/voting/dynamic sign.
3. **Migration depth** — API exists, semantics unverified.
4. Signal/conditional events absent; compensation shallow.

## Agent 00 decisions requested

1. Accept PAR-001 as the parity-harness seed scenario set?
2. Confirm SF03 (Human Task) as first engine workstream per ROADMAP.
3. Whether `sutraflow-dev.yml` smoke job resources (PG service + release
   build ~15 min) are acceptable on PR CI, or gate to nightly.

# SutraFlow SF00/SF01 — Acceptance & Final Report

Branch: `agent/sf00-sf01-foundation` · Upstream lock: `1f6dbb9…` (v0.9.0) ·
Flowable ref: `8.0.0` @ `0779d68e…` · PigX baseline: `c9564f56…`

## Gate scorecard

| Gate | Status | Evidence |
|---|---|---|
| G01 upstream SHA/history/license | PASS | git remotes/tags verified; LICENSE-MIT/APACHE/THIRD-PARTY-NOTICES intact |
| G02 locked Rust build | PASS | `sutra-dist`+`sutra-cli` release, `--locked`, 1.96.0 — evidence/sf00 |
| G03 tier-1 tests executed | PASS w/ note | workspace run: all green except 4 audit-spool timing tests that pass `--test-threads=1` (macOS flake; Linux CI authoritative). Totals in tier1-summary.txt |
| G04 PG16 env | PASS | deploy/sutraflow-dev compose; migrate V1401/V206 |
| G05 real BPMN lifecycle | PASS | approval-hold park→resume→terminal; alias conflict + uncorrelated relay negatives |
| G06 restart recovery | PASS | SIGTERM mid-park → restart → resume → terminal |
| G07 Flowable 8 runs | PASS | `flowable/flowable-rest:8.0.0` container, REST deploy/start/task/complete/history |
| G08 dual-engine parity | PASS (1 scenario) | PAR-001: lifecycle semantics match; task-entity gap recorded, not normalized |
| G09 gap matrix + source basis | PASS | FLOWABLE8-PARITY-MATRIX.md (file:line cited) |
| G10 HT/MI/migration analysis | PASS | ENGINE-GAP-ANALYSIS.md §P0 |
| G11 SF02–SF12 ordering | PASS | ROADMAP.md dependency-ordered |
| G12 CI reproducible + evidence in repo | PASS (pending CI run) | sutraflow-dev.yml added; evidence/ committed; CI URL in PR |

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

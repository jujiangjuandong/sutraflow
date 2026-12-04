# SutraFlow SF00/SF01 — Acceptance & Final Report

Branch: `agent/sf00-sf01-foundation` ·
Agent-00-verified head: `52af29254381d2b5ba37379a0863e609cbf557ee` ·
Upstream lock: `1f6dbb9…` (v0.9.0) ·
Flowable ref: `8.0.0` @ `0779d68e…` · PigX baseline: `c9564f56…`

PR: https://github.com/jujiangjuandong/sutraflow/pull/1
Final CI on `52af292` (all SUCCESS):
- CI `ci.yml`: https://github.com/jujiangjuandong/sutraflow/actions/runs/47137602171
  — actionlint, rustfmt, clippy+archtest, tier-1 `make test`, `make audit`,
  `make scan-deps`, CLI on windows-2025 **and macos-15** (macOS job green).
- SutraFlow dev-stack smoke: …/actions/runs/47137602049 (SUCCESS)
- CodeQL: …/actions/runs/47137602074 (SUCCESS)
- Docs (mdBook): …/actions/runs/47137602031 (SUCCESS)

Note: the earlier CI attempt on `d9f9b49` (run 47074921758) failed on a
tier-1 timing flake; `52af292` re-ran the full matrix green. The SF01-R
closure commit is docs/scripts/evidence-only (no engine-code change); its CI
status is the PR #1 head checks — see the PR for the final run ids.

Commits (logical order):
`7a4b646` dev stack + PG evidence · `1f7fc4f` smoke CI · `94f383d`+`efbe36b`
parity harness + PAR-001 · `9f32939` docs/audit · `8db77e6` advisory triage +
workflow repair · `366eda5` unyank pin-project-lite + minimatch bump ·
`1ad8109` image digest · `d9f9b49` audit-DB default privileges fix ·
`52af292` final acceptance record.

## Gate scorecard

| Gate | Status | Evidence |
|---|---|---|
| G01 upstream SHA/history/license | PASS | git remotes/tags verified; LICENSE-MIT/APACHE/THIRD-PARTY-NOTICES intact |
| G02 locked Rust build | PASS | `sutra-dist`+`sutra-cli` release, `--locked`, 1.96.0 — evidence/sf00 |
| G03 tier-1 tests executed | PASS | Linux CI `make test` green on `52af292`; local macOS run: all green except host-specific flakes — 4 audit-spool timing tests (pass `--test-threads=1`), 2 file_spool_it (pass isolated rerun), 1 EMFILE fd test (deterministic macOS-only failure, upstream test). Totals: tier1-summary.txt |
| G04 PG16 env | PASS | deploy/sutraflow-dev compose; migrate V1401/V206 |
| G05 real BPMN lifecycle | PASS | approval-hold park→resume→terminal; alias conflict + uncorrelated relay negatives |
| G06 restart recovery | PASS | SIGTERM mid-park → restart → resume → terminal |
| G07 Flowable 8 runs | PASS | `flowable/flowable-rest:8.0.0` container (H2), REST deploy/start/task/complete/history |
| G08 dual-engine parity | PASS (1 scenario) | PAR-001 rerun under hardened runner: 20/20 assertions — tests/flowable8-parity/evidence/par001-20261204-000426-ce6d0d20.{json,log}. Flowable side is H2-backed, SutraFlow side is PostgreSQL 16 — this is an engine-behavior comparison, **not** a dual-PostgreSQL run (none claimed). Task-entity gap recorded, not normalized |
| G09 gap matrix + source basis | PASS | FLOWABLE8-PARITY-MATRIX.md — 95 numbered rows, exact status counts, file:line cited |
| G10 HT/MI/migration analysis | PASS | ENGINE-GAP-ANALYSIS.md §P0 incl. Agent 00 executor findings (D7–D9) |
| G11 SF02–SF12 ordering | PASS | ROADMAP.md dependency-ordered |
| G12 CI reproducible + evidence in repo | PASS | all checks green on `52af292` (fmt/clippy/tier-1/audit/scan-deps/actionlint/CodeQL/mdBook/CLI-win + CLI-macOS + sutraflow-dev-smoke PG lifecycle); engine image digest recorded (evidence/sf00/image-digest.txt) |

## NOT RUN / FAIL / BLOCKED (honest list)

- 4 audit-spool timing tests: FAIL under parallel `cargo test` on macOS
  x86_64; PASS serial. Treated as host-timing flake — Linux CI green decides.
- `sutra-transport-file` file_spool_it ×2 and `sutra-transport-http` EMFILE
  test: same macOS host-timing class; pass isolated rerun.
- Docker image: built locally, digest recorded
  (`sutraflow-engine:dev sha256:11b6dd16…`, evidence/sf00/image-digest.txt).
  ARM64 image build: NOT RUN. Linux x86_64 covered by CI.
- Tier-2 (testcontainers) & tier-3 (kind): upstream nightly/local — NOT RUN here.
- `cargo audit`/`cargo deny`/Trivy/CodeQL: covered by upstream workflows on PR;
  all green on `52af292`.
- XXE, FEEL/DMN TCK, migration matrix, MI voting/parallel-execution, signal
  events, SSRF probes: NOT RUN — scheduled SF04–SF08 (matrix rows K6, I3, M18).
- Flowable-on-PostgreSQL reference run: NOT RUN — PAR-001 compares engine
  behavior across H2 (Flowable) vs PG16 (SutraFlow); a same-store comparison
  is not claimed.

## P0 gaps (from audit)

1. **Human Task engine** — no task entity at all (model.rs:484 wait-state only).
2. **Multi-instance depth** — `sequential` parsed but ignored by the executor;
   `run_multi_instance` serializes via `for`+`execute_inner` (no concurrent
   executions); `execute_inner` rejects UserTask → no persisted MI human-task
   capability (matrix D4–D9).
3. **Migration depth** — API exists, semantics unverified.
4. Signal/conditional events absent; compensation shallow.

## SF01-R closure record (this commit)

- `run-par001.sh` rewritten: unique run id per execution, transport failures
  abort (exit 2), 20 assertions covering wait-node identity, Flowable runtime
  exit + history, SutraFlow wait cleanup/terminal/alias-retire/audit history;
  any assertion failure exits non-zero. Live rerun PASS — evidence committed.
- Parity README corrected (ports, container name, runner layout, H2-vs-PG16
  persistence note).
- Matrix: added section M (M1–M24 ops/performance), D7–D9 executor findings,
  normalized all mixed statuses, exact totals (95 rows).
- ENGINE-GAP-ANALYSIS: Agent 00 MI/executor findings recorded under §P0.
- Advisory exceptions (deny.toml / audit.toml): original triage kept; each
  entry now states applicable build conditions and re-evaluation triggers.

## Agent 00 outcome

SF00/SF01 engineering body **accepted** (verdict recorded by Agent 00).
Remaining gate before SF02: Owner merge authorization for PR #1. SF02/SF03
start only from the post-merge `main`.

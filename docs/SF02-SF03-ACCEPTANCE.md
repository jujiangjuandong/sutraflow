# SutraFlow SF02-R / SF03 — Acceptance & Delivery Report

Branch: `agent/sf03-a-human-task-entity` (single integration branch; PR #3's
commits are ancestors of this branch — PR #3 is superseded by PR #4).
PR: https://github.com/jujiangjuandong/sutraflow/pull/4
Base: `main` @ `7cab326` (merge of PR #1). Head at report time: `7d18def`.

Session start SHA (this round's first observed head): `d5050ee`.
Final SHA: `7d18def` (22 commits ahead of `main`, plus this report commit).

Reference engines: Flowable `8.0.0` (`flowable/flowable-rest:8.0.0`, H2 —
behavioral reference only, never a runtime dependency). SutraFlow side:
`sutra-engine` debug build on real **PostgreSQL 16** (`sutraflow-postgres`,
engine DB `sutra` + independent audit DB `sutra_audit`).

## 1. Git

- Start SHA: `d5050ee947bdcd49caefb8fbaf1528d559bcf8e7`
- Final SHA: `7d18def` (see PR #4 head for the report-commit SHA)
- Commits this session: `3336d10` probe re-verification evidence+docs,
  `7d18def` unyank `ecdsa 0.17.1` / `serde* 1.0.230` (CI supply-chain fix).
- Prior SF02/SF03 body (already on the branch): `bbea581`…`d5050ee` —
  SF02-A probes+ADRs, SF02-B `activity_instance_id` + fail-closed waits,
  SF03-A `human_task` entity + `<q:task>` binding, SF03-B task API + IdP SPI +
  resume path, SF03-C HT01–HT24 probes, SF03-E TASK_* audit events,
  supply-chain bumps (sqlx 0.9 / jsonwebtoken 12 / rsa 0.10), SF04-A MI ADR +
  PAR-012/013 fixtures.

## 2. Implemented capabilities (verified, not structural claims)

- **SF02-R01 execution identity** — `activity_instance_id =
  <instance_id>:<activation_seq>` minted per node activation; persists through
  snapshot (`sutra.activationSeq`, `sutra.waitAct.*`), audit spool/SQL/OTel.
  ADR: `docs/SF02-EXECUTION-IDENTITY-ADR.md`.
- **SF02-R02 scoped waits** — waits inside embedded subprocess / transaction /
  event-subprocess / inlined callActivity scopes **fail closed** with
  `SUTRA.DISPATCH.WAIT.UNSUPPORTED_CONTEXT` (no silent bypass). True
  scope-aware suspend remains future work — recorded as an open gap, not
  claimed.
- **SF02-R03 multi-instance base** — every MI/loop iteration reports its own
  `NODE_ENTERED`/`NODE_LEFT` under a distinct `activity_instance_id`
  (PAR-010: 3 parallel + 2 sequential iterations match Flowable's historic
  activity counts). `multiInstanceLoopCharacteristics` on `userTask` /
  `receiveTask` / catch events is **rejected at load time**
  (`SUTRA.CONFIG.BPMN.UNSUPPORTED_ELEMENT`) instead of parking forever.
  `sequential` is still parsed-but-unwired for non-waiting inner nodes
  (semantically serial either way; real concurrent fan-out is SF04-B per
  `docs/SF04-MULTI-INSTANCE-ADR.md`).
- **SF02-R04 transaction atomicity** — step-commit model: snapshot +
  `waiting_event` + `human_task` writes + variable updates commit in ONE
  transaction (`docs/SF02-TRANSACTION-BOUNDARIES.md`,
  `docs/SF03-HUMAN-TASK-ADR.md`). Verified by PG step-commit tests
  (HT13/HT14 halves), live stale-version 409 (HT07), cancel sweep in one
  commit (HT15), audit-outage spool recovery (HT22), `kill -9` crash
  consistency (HT23).
- **SF03-01…03 human-task entity + lifecycle + IdP SPI** — `human_task`
  table (V1501/V1502) with task_id/tenant/instance/activity_instance/
  process ids/definition key/assignee/owner/status/priority/due/follow-up/
  local vars/version/timestamps; `human_task_history`, `human_task_comment`,
  `human_task_identity_link`, `human_task_event_seq` (audit ordinal).
  Lifecycle: create/claim/unclaim/assign/delegate/resolve/complete/cancel —
  all inside the step-commit transaction, `FOR UPDATE` + version fencing,
  TASK_* audit events as the reliable projection. `TaskIdentityProvider`
  SPI (`inventory`-pluggable, claims-only default, fail-closed).
- **SF03-04 UserTask integration** — `<q:task>` binding on `userTask`
  creates the task row in the same commit that parks the instance; complete
  atomically flips task + resumes token. Channel-driven `userTask`
  (`<q:source>`) unchanged (HT20/HT21 prove no bypass).
- **SF03-05 task REST API** — deployment-scoped
  `GET/POST /deployments/{d}/tasks[/{id}[/claim|unclaim|assign|delegate|
  resolve|complete|history|comments|identity-links|variables]]` with
  paging, status/assignee/candidate/instance filters, stable error codes,
  idempotency keys, tenant + per-task authorization via verified OIDC claims.
- **SF03-06 history/audit** — `…/history`, `…/comments`, TASK_* events in the
  independent audit DB + durable spool; todo/done/candidate views.
- **SF03-07 security** — cross-tenant 404s, ineligible claim/complete 403,
  concurrent claim single-winner (200/409), stale-version 409, delegate/
  transfer revocation, audit-DB outage recovery via spool, crash recovery.
- **Supply-chain** — sqlx 0.8→0.9 (workspace), jsonwebtoken 10→12,
  rsa 0.9→0.10 (`mysql-rsa` feature preserved), rand 0.8→0.10,
  serde_json→1.0.157; ~120 dynamic-SQL sites wrapped in
  `sqlx::AssertSqlSafe`; unyanked ecdsa/serde bumps.

## 3. Database migrations

- Engine: `V1501__human_task.sql` (entity + RLS policy + indexes),
  `V1502__human_task_event_seq.sql` (per-task history ordinal). History now
  at V1502; additive only, no destructive change.
- Audit: `V207__audit_event_activity_instance.sql` (`activity_instance_id`
  column on `audit_event`).
- Compatible: old snapshots without `sutra.activationSeq`/`waitAct.*`
  reconstruct with defaults; `waiting_event` schema unchanged.

## 4. Execution state machine & transaction boundary

Single token executor (`sutra-executor`); no second state machine. A step
commit writes: instance snapshot, satisfied/parked `waiting_event` rows,
`human_task` creates/cancels/completes (`StepTaskWrite` guard inside the
resume commit), variable updates — atomically. Resume paths: channel
message, task complete, timer fire, admin cancel. Identity:
`activity_instance_id` is the per-activation key everywhere (task rows,
wait bindings, audit, OTel).

## 5. Flowable 8 parity results (re-run 2026-12-11 @ `3336d10`)

| Probe | Semantics | SutraFlow verdict |
|---|---|---|
| PAR-001 | start→wait→complete→terminal | PASS 20/20 |
| PAR-002…008 | XOR/parallel/inclusive joins, loop re-entry, dual waits, interrupting + non-interrupting timer boundaries | PARITY (all checks PASS) |
| PAR-009 | wait inside embedded subprocess | EXPLICIT-UNSUPPORTED (`INSTANCE_FAILED` + `SUTRA.DISPATCH.WAIT.UNSUPPORTED_CONTEXT`) — was silent bypass |
| PAR-010 | parallel+sequential MI over service tasks | PARITY (3+2 per-iteration `NODE_ENTERED`, distinct aii) |
| PAR-011 | MI over userTask | EXPLICIT-UNSUPPORTED (load-time `SUTRA.CONFIG.BPMN.UNSUPPORTED_ELEMENT`) — was infinite park |

Count reconciliation (the earlier 8/10-vs-7/10 inconsistency): of the ten
SF02 probes PAR-002…011, **8 are behavioral PARITY and 2 are recorded
EXPLICIT-UNSUPPORTED** — both unsupported cases fail loudly, which is the
required behavior, not a pass. PAR-001 is a separate PASS. Nothing is
counted as functional equivalence that isn't.

HT suite (SutraFlow contract probes, real RS256 OIDC + PG16): driver
15/15 scenario groups PASS covering HT01–HT11, HT15–HT21, HT24 (24/24
requirement rows incl. PG-test-covered HT13/14 and manual HT12/22/23
evidence). Fresh evidence: `tests/flowable8-parity/evidence/*20261211*`.

## 6. Tests added / executed

- Live probes this session: PAR-001 (20 checks) + PAR-002…011 (157 checks)
  + HT driver (136 checks) — all PASS, evidence JSONs committed.
- Rust suites added earlier on the branch: `sutra-persistence` PG
  human_task + step-commit tests, `sutra-engine` task API unit tests,
  loader `<q:task>` tests, executor pending-task tests.
- CI `tier-1 tests (make test)` green on `d5050ee`; re-running on `7d18def`.

## 7. CI

- `d5050ee` (pre-report head): all 13 checks SUCCESS — runs
  48157564149 (ci.yml), 48157564150 (dev-smoke), 48157564153 (CodeQL),
  48157564120 (mdBook).
- `3336d10`: supply-chain job FAILED — crates.io yanked `ecdsa 0.17.0`,
  `serde/serde_core/serde_derive 1.0.229`; fixed by `7d18def`
  (`cargo update` patch bumps; `cargo check --workspace` clean locally).
- `7d18def`/`90dd367` (final head): all checks SUCCESS — ci.yml run
  48738795305 (actionlint, rustfmt, clippy+archtest, tier-1 `make test`,
  `make audit`, `make scan-deps`, CLI windows-2025 + macos-15),
  dev-stack smoke run 48738795451, CodeQL run 48738795608, mdBook run
  48738795706.

## 8. Concurrency & fault-injection evidence

- HT04 concurrent claim → exactly one 200, one 409, single assignee row.
- HT07 repeat complete → 409; stale `version` → 409; single COMPLETED
  history row (DB-verified).
- HT22 audit DB `ALLOW_CONNECTIONS false` → claim still commits; TASK_*
  events buffered in durable spool, shipped after re-enable.
- HT23 `kill -9` with parked task → post-restart claim/complete works;
  zero orphan OPEN tasks.
- PAR probes assert DB final state (`instance_state.terminal_at`,
  `waiting_event` cleanup, `alias_index.live`, audit seq) not just HTTP.

## 9. Open P0/P1 (honest list)

- **P0**: scope-aware waits inside embedded subprocess/transaction/event
  scopes — currently explicit `INSTANCE_FAILED`, not real suspend/resume
  (SF02-R02 partial: no silent skip ✓, true support ✗).
- **P0**: multi-instance depth — `sequential` unwired, no concurrent
  fan-out, no MI human tasks (fails closed), no nrOf* counters, no voting
  semantics → SF04-B per `docs/SF04-MULTI-INSTANCE-ADR.md`.
- **P1**: standalone task-cancel REST verb (cancel arrives via instance
  cancel / interrupting boundary only); task attachments; task-due
  scheduler actions; full external IdP directory (K5/M23 PARTIAL);
  migration-depth matrix (E1); signal/conditional events (F1/F2);
  Prometheus metrics; load/soak numbers.

## 10. PASS / FAIL / BLOCKED / NOT RUN

- PASS: PAR-001, PAR-002…008, PAR-010 (parity); PAR-009, PAR-011
  (explicit-unsupported, verified); HT01–HT24; all CI checks on `d5050ee`.
- FAIL: none open.
- BLOCKED: PAR-012/013 (MI userTask) → SF04-B implementation.
- NOT RUN: Flowable-on-PostgreSQL reference (Flowable side is H2 — engine
  behavior comparison only, not claimed otherwise); mssql tier-2 suites
  locally (CI nightly); tier-3 kind; XXE/FEEL-TCK/SSRF probes (SF08);
  multi-node failover, backup/restore, load tests (SF12).

## 11. SF04 entry conditions

ADR-SF04-01 (`docs/SF04-MULTI-INSTANCE-ADR.md`) accepted-for-implementation:
`(node_id, activity_instance_id)`-keyed wait frontier + `waiting_event`
activity column, MI runtime record in snapshot, fan-out/join, `nrOf*`
counters, `max_active=1` for sequential, then lift the loader rejection on
`userTask` MI. PAR-012/013 fixtures already deployable-shaped.

## 12. PigX-Rust / Didaima-usable surface (verified live)

Deploy `.sutra` package → start instance via channel → park at managed
`<q:task>` userTask → `GET /deployments/{d}/tasks` (filters/paging) →
claim/assign/delegate/resolve/complete → instance resumes → history +
TASK_* audit. Instance query/cancel, task history/comments/variables,
tenant isolation via OIDC claims, idempotent writes, atomic
commit-or-nothing semantics. NOT yet available: MI user tasks, scoped
subprocess waits, standalone task-cancel verb, Job API, Prometheus metrics.

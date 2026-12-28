# SF03-C Human-Task Acceptance Matrix — HT01 … HT24

Live probes against **SutraFlow** (`sutra-engine` debug build, PostgreSQL 16,
`http://127.0.0.1:18080`) with **real RS256 bearer tokens** — the engine runs
with `sutra.admin.oidc.*` configured (static inline JWKS, issuer
`https://ht-probe.invalid`, audience `sutra-ht`). Flowable 8.0.0 is the
behavioral reference; these probes assert SutraFlow's own contract (the task
API has no Flowable REST counterpart to diff against).

Drivers: `tests/flowable8-parity/runners/ht_probes.py` (+ `ht_jwt.py` RS256
minting via openssl, `ht_lib.py` API/DB helpers, `lib_probe.py`).
Fixtures: `tests/flowable8-parity/sutra-packages/ht-{probe,probe-b,loop,par,timer,smoke}`.
Evidence: `tests/flowable8-parity/evidence/ht*-*.json` (logs are git-ignored).

Principals: `ann`/`alice`/`bob` (candidate users), `carol` (candidate via
`finance` group), `dave` (ineligible), `otto` (tenant `other`).

## Results (2026-12-07, engine @ 3d4e839; **re-verified 2026-12-11 @ `d5050ee`** post-sqlx-0.9/jsonwebtoken-12/rsa-0.10 supply-chain merge — driver re-run 15/15 scenario groups PASS, fresh evidence `ht*-20261211-*.json`; PAR-001…011 re-run same day, all PASS — see `docs/SF02-PROBE-MATRIX.md`)

| Probe | Requirement | Result | Evidence |
|---|---|---|---|
| HT01 | Start → real OPEN task | PASS — row OPEN, `activity_instance_id=<iid>:2`, tenant `ht`, `TASK_CREATED` audit | ht01-*.json |
| HT02 | Correct candidate claims | PASS — ann → ASSIGNED v2, `TASK_CLAIMED` | ht02-*.json |
| HT03 | Wrong candidate denied | PASS — dave 403 (user+group miss), carol group-claim 200 | ht03-*.json |
| HT04 | Concurrent claim, one winner | PASS — {ann:409, bob:200}, single assignee | ht04-*.json |
| HT05 | Non-assignee complete denied | PASS — carol/alice 403, task stays ASSIGNED/bob | ht05-07-*.json |
| HT06 | Legal complete advances token | PASS — COMPLETED + `terminal_at` in one commit | ht05-07-*.json |
| HT07 | Repeat complete idempotent-deny | PASS — 409, single COMPLETED history row, stale version 409 | ht05-07-*.json |
| HT08 | Delegate + Resolve | PASS — delegate → assignee=bob owner=ann; owner complete 403; resolve → back to ann | ht08-*.json |
| HT09 | Transfer revokes old handler | PASS — assign→bob owner=ann; ann complete/delegate 403; bob completes | ht09-*.json |
| HT10 | Task-local variable isolation | PASS — PUT/GET roundtrip; TaskB unaffected; ineligible write 403 | ht10-*.json |
| HT11 | Cross-tenant isolation | PASS — tenant=ht gets 404 on tenant=other task (get/claim/list); otto works | ht11-*.json |
| HT12 | Restart durability | PASS — SIGTERM restart: task OPEN→claim→complete→terminal | ht12*.json |
| HT13 | Create-tx failure → no orphan | PASS (by construction + PG tests) — `StepWrite.tasks` commits Create in the same tx as snapshot+waits; `sutra-persistence` step tests prove rollback leaves zero rows | PG suite |
| HT14 | Complete-tx failure → no ghost | PASS — `StepTaskWrite::Complete` guard inside the resume commit; guard miss fails the whole step; live stale-version 409 (HT07) | ht05-07 + PG suite |
| HT15 | Terminal cancel sweeps tasks | PASS — `POST /sutra/instances/{id}/cancel` → task CANCELLED same commit, `TASK_CANCELLED` | ht15-*.json |
| HT16 | Interrupting timer ↔ task consistency | PASS — PT4S boundary → task CANCELLED + instance terminal via EndLate | ht16-*.json |
| HT17 | Re-entry → new activity identity | PASS — second Review task has `activity_instance_id=<iid>:4` ≠ `:2` | ht17-18-*.json |
| HT18 | Late request can't hit new task | PASS — old task id complete → 409; new task completes normally | ht17-18-*.json |
| HT19 | V1/V2 version isolation | PASS — same process id, two deployments/versions; cross-deployment get 404; each completes independently | ht19-*.json |
| HT20 | Channel userTask regression | PASS — WaitGate (no `q:task`) waits MESSAGE, mints no task, completes via channel; managed Review coexists | ht20-21-*.json |
| HT21 | No channel bypass of managed task | PASS — posts to `htl-wait`/`htl-start` while parked at managed Review: task stays OPEN, no advance (500/409 refusals) | ht20-21-*.json |
| HT22 | Audit DB outage recovery | PASS — `ALTER DATABASE sutra_audit ALLOW_CONNECTIONS false`: claim committed (row authoritative), `TASK_CLAIMED` buffered in durable spool, shipped after re-enable; seq band 1e9+ | ht22*.json |
| HT23 | Crash consistency | PASS — `kill -9` with parked task: post-restart claim/complete works; zero orphan OPEN tasks (task↔WAITING join sweep) | ht23*.json |
| HT24 | Pagination + permission | PASS — limit/offset pages disjoint, `total` correct; `view=candidates` hides dave, shows carol | ht24-*.json |

24/24 probes pass or are covered by the cited lower-tier evidence.

## Defect found and fixed by this suite

**HT17/HT20 exposed a real bug** (`bridge.rs` `step_task_writes`): a re-park
step's `satisfied_wait_nodes` includes nodes parked *fresh* by that step, and
`CancelNode` was fenced by `wait_activity[node]` — the NEW activation's
`activity_instance_id`. The sweep therefore cancelled the task the same commit
had just created (observed: `TASK_CREATED` projected `toStatus=CANCELLED`).

Fix: cancel sweeps now apply **before** creates in the step's task writes. A
sweep can never legitimately target a same-step create —
`(instance_id, activity_instance_id)` is unique per activation, so a fresh
park's aii cannot already have a task row. Committed as `3d4e839`.

Residual edge (documented, not hit by any probe): a node whose wait is
*satisfied* by a non-task cause AND re-parked in the same step would leave its
OLD task open — the fence names the new aii either way. No current BPMN shape
produces this (managed-task waits resolve only via task complete, timer
boundary, or cancel sweep).

## Environment notes

- Engine runs the **debug** binary with `SUTRA_ADMIN_OIDC_*` (issuer/audience/
  inline JWKS/role-claim) — DevOpen cannot express multi-identity probes.
- `ht_jwt.py` keys live under `/tmp/ht-probe-keys` — a `/tmp` wipe requires
  re-minting the JWKS and restarting the engine (done twice this session).
- `human_task`/`instance_state` are RLS-scoped; probes read via the
  `sutraflow` superuser (`docker exec … psql`).
- HT13/HT22-style mid-transaction fault injection is covered by PG step-commit
  tests and the live audit-outage probe respectively; a `test-hooks` kill-point
  exists on `PersistenceBridge` for future in-process crash drills.

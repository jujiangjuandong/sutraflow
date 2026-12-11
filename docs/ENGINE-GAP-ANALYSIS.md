# Engine Gap Analysis — SF01 → SF02..SF12

Source-level audit of Sutra v0.9.0 vs Flowable 8.0.0 semantics. Statuses per
FLOWABLE8-PARITY-MATRIX.md. Priorities: P0 = blocks enterprise BPMN parity;
P1 = required for production adoption; P2 = completeness; P3 = long-term.

## P0 — Human Task Engine (SF03)

**Finding.** `sutra-bpmn/src/model.rs:484` — `Node::UserTask { id, name,
channels }` is a *wait state*: the token parks until a message arrives on a
bound channel. There is **no task table** in `sutra-persistence/src/stores/`
(no ACT_RU_TASK analogue): no assignee/owner/candidate users/groups, no
claim/unclaim/assign/delegate/resolve/transfer/complete/reject, no task
local variables, priority, due/follow-up dates, comments, attachments,
identity links, todo/done queries, or task history.

**Feasibility (good news).** The wait-state machinery already provides:
durable park (`waiting_event`), correlation (`alias_index`), resume dispatch,
instance state snapshots, audit events, RLS. A Human Task engine can be added
as a **new store + task API + a task-aware resume path** without rewriting the
token executor: model `userTask` gains optional human-task attributes; when
present, park creates a `task` row bound to the waiting instance; completing
the task emits the same resume signal a channel message would. Legacy
channel-driven userTask keeps working unchanged (backward compatible).

**Design sketch.** `task` table (id, deployment_id, instance_id, execution/
node ref, task_definition_key, assignee, owner, candidate_users/groups,
priority, due_date, follow_up, local vars JSONB, status, tenant), identity
links table, task history (append-only, audit DB), candidate-group resolution
via Identity Provider SPI (new `sutra-identity-spi` crate — users/groups are
external by principle §2.1). API: `/sutra/tasks/*` (query/claim/complete/…)
mirroring Flowable TaskService semantics, not its REST paths.

**SF03 update (2026-12-08):** implemented on `agent/sf03-a-human-task-entity`
as designed — `human_task` table in the engine DB (not a separate identity
crate; the SPI is `TaskIdentityProvider` in `sutra-engine`, `inventory`-
pluggable with a claims-only default), `<q:task>` binding on `userTask`,
task lifecycle in the step-commit transaction, deployment-scoped
`/deployments/{d}/tasks/*` API, TASK_* audit events. 24/24 live probes pass
on PostgreSQL 16 (`docs/SF03-HT-PROBE-MATRIX.md`). Still open vs Flowable:
attachments, task-due scheduler actions, standalone task-cancel verb,
multi-instance human tasks (D9 — still fails closed), and a full external
directory behind the IdP SPI (K5/M23 PARTIAL).

## P0 — Multi-instance depth (SF04)

`MultiInstance` node exists (sequential flag, loopCardinality,
loopDataInputRef collection, inputDataItem, FEEL completionCondition) but
lacks: nrOfInstances/Active/Completed counters, element-variable scoping per
instance, 会签/或签/顺序签 voting semantics, dynamic add/remove sign, sibling
cancellation, per-instance variable isolation guarantees, idempotent
completion. Dynamic MI execution semantics (Flowable creates/removes
executions at runtime) must be verified against the token model before
designing — SF04 starts with a semantic probe suite.

**Agent 00 executor findings (source-verified, SF01-R):**

- `sequential` is parsed (`sutra-bpmn/src/model.rs:560`,
  `loader.rs:1685`) but **never reaches execution**: the `Node::MultiInstance`
  arm destructures with `..` (`sutra-executor/src/executor.rs:1497-1504`) and
  `run_multi_instance` has no sequential parameter (`executor.rs:4096-4105`).
- `run_multi_instance` is a `for` loop calling `execute_inner` per iteration
  (`executor.rs:4111-4123`) — there is **no concurrent execution fan-out**;
  a parallel MI is silently serialized inside one token pass.
- `execute_inner` (`executor.rs`) accepts only ServiceTask /
  ScriptTask / ManualTask / CallActivity / SubProcess. `UserTask` hits the
  `other =>` fatal arm — it **fails closed** (good) but means **no persisted
  multi-instance human-task execution exists at all**. Any SF03 human-task
  design must therefore introduce real per-instance activity identity first
  (SF02-02), not assume the MI loop can host tasks.

**SF04-A update (2026-12-09):** design accepted-for-implementation in
`docs/SF04-MULTI-INSTANCE-ADR.md`. Core decision: the wait frontier becomes
`(node_id, activity_instance_id)`-keyed (the `waiting_event` activity column
deferred in SF02-B §6 is now required — MI is its consumer), an MI runtime
record lives in the snapshot, and parallel MI fans out N independently
parkable iterations. `sequential` becomes honored via `max_active = 1` on the
same record. Still open per the ADR: dynamic add/remove (SF05), voting
semantics, LoopDataOutputRef.

**SF02-B update (2026-12-04):** `activity_instance_id` now exists — every
node activation mints `<instance_id>:<activation_seq>`, each MI/loop
iteration reports its own `NODE_ENTERED`/`NODE_LEFT` under a distinct id
(PAR-010 parity: 3+2 vs Flowable), and the id persists through the snapshot
(`sutra.activationSeq`, `sutra.waitAct.*`), audit spool/SQL/OTel. Still
open: `sequential` remains parsed-but-unwired (all iterations still run
inline serially — no concurrent fan-out), `waiting_event` carries no
activity column yet, and MI `userTask`/`receiveTask`/catch-event loops are
rejected at load (`SUTRA.CONFIG.BPMN.UNSUPPORTED_ELEMENT`) rather than
parked.

## P0 — Dynamic migration depth (SF05)

`/admin/instances/{id}/migrate` + `sutra-engine/src/migrate.rs` exist
(deployment node-index based). Unverified vs Flowable: arbitrary historic-
node rollback, 1:N/N:1 execution moves, parallel-branch cancellation, MI-state
preservation, timer/event-subscription/human-task consistency during moves,
failure rollback atomicity. Needs a dedicated migration test matrix before
any "supported" claim.

## P1 — Events & subprocess gaps (SF06)

Missing node kinds: **signal events, conditional events**. Present but
shallow: compensation (boundary kind exists; handler semantics partial),
non-interrupting boundary variants need matrix tests. Call activity /
transaction / ad-hoc / event subprocess exist in the model.

## P1 — Jobs & async parity (SF06)

Durable `timer_schedule`, leader-gated poller, `lease`+heartbeat,
`dead_letter`+replay exist. Missing/unverified: async-before/after activity
flags, job retry/backoff policy surface, dead-letter for failed jobs vs
messages, tenant-fair scheduling, job query API.

## P1 — Expression & decision parity (SF07)

`sutra-feel`/`sutra-dmn` are real but unverified against DMN TCK and FEEL
edge cases (temporal, numeric precision, list/context/range, hit-policy
matrix). FEEL≠JUEL is an accepted divergence — do NOT add JVM expression
compat.

## P2 — API/SDK/ops (SF09, SF12)

No Task/Job/History REST surface yet (admin instance history exists).
No standalone Rust SDK crate (engine lib is embeddable — formalize).
Prometheus metrics endpoint not found; OTLP tracing exists (opt-in).
No load/soak numbers — performance claims forbidden until SF12 measures.

## P2 — Security hardening (SF08)

Verify: XXE in BPMN/DMN XML, expression sandbox limits, outbound HTTP SSRF/
DNS-pinning (PigX P16-R lesson — port the *requirement*, not the Java code),
request-size limits, path escape in package/archive handling, tenant model
beyond deployment labels.

## Explicit non-goals this round

- No ACT_* schema cloning (task §2.4).
- No JUEL/Java expression compatibility.
- No PigX/Didaima coupling.
- No engine-core refactor before SF01 sign-off.

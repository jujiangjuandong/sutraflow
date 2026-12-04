# SF03-A Human Task Engine — entity, state machine, binding, transactions

Status: design accepted for implementation (branch `agent/sf03-a-human-task-entity`).
Builds on `docs/SF02-EXECUTION-IDENTITY-ADR.md` (`activity_instance_id`) and
`docs/SF02-TRANSACTION-BOUNDARIES.md` (the single step-commit primitive).

## 1. What a managed human task is

A `userTask` BPMN node bound for managed execution creates a durable
`human_task` row **in the same step commit** that parks the instance's
token at that node. The row is the authoritative task state; the token
snapshot + `waiting_event` row remain the authoritative *flow* state —
there is no second flow state machine (SF02-02 constraint). The task row
references flow state by identity, never duplicates it.

### 1.1 BPMN binding (SF03-D)

A managed task is declared by a `<q:task>` child of the `userTask`'s
`extensionElements`:

```xml
<bpmn:userTask id="Approve" name="Approve payment">
  <bpmn:extensionElements>
    <q:task assignee="${payload.approver}"
           candidateUsers="finance-leads"
           candidateGroups="approvers"
           priority="50"
           dueDate="${payload.dueAt}"
           followUpDate="${payload.followUpAt}"/>
  </bpmn:extensionElements>
  ...
</bpmn:userTask>
```

Rules (enforced at load, `SUTRA.CONFIG.BPMN.*`):

- `<q:task>` and `<q:source>` on the same `userTask` is a **load error** —
  a node may not have both a managed task and a channel-driven wait
  (two completion paths would bypass permission gates).
- `<q:task>` is valid only on `userTask`. Attributes are optional; an
  absent `assignee`/`candidateUsers`/`candidateGroups` yields an
  unclaimable-by-nobody task only if ALL THREE are absent — that is a
  load error (`SUTRA.CONFIG.BPMN.TASK.NO_CANDIDATES`), because a task
  nobody can ever claim is a guaranteed stuck instance.
- `assignee`/`candidateUsers`/`candidateGroups` accept a comma-separated
  list of literals or ``${…}` FEEL expressions evaluated once at task
  creation against the instance variables (same evaluator seam as
  conditions). `priority` is an integer 0–100 (default 50). `dueDate` /
  `followUpDate` are RFC 3339 literals or ``${…}` FEEL expressions resolving
  to a string/datetime.
- `xsd/q.xsd` gains the `TaskType` — a semver-minor addition to the `q:`
  vocabulary (new element, no existing attribute changes).

Channel-driven `userTask` (`<q:source>` only) is untouched — upstream
approval-hold keeps working (HT20).

## 2. The `human_task` table (engine database, new V15xx family)

Authoritative state lives in the **engine database** — never only in the
audit database (SF03-E). One row per task:

| column | type | notes |
|---|---|---|
| `task_id` | uuid PK | minted at creation |
| `deployment_id` | varchar(64) | RLS-scoped like every engine table |
| `tenant_id` | varchar(128) | from the package's `tenant` label |
| `instance_id` | uuid | process instance |
| `process_id` | varchar(255) | archive-local process id |
| `process_version` | varchar(64) | package `version` label — V1/V2 isolation (HT19) |
| `node_id` | varchar(255) | `activity_definition_key` |
| `activity_instance_id` | varchar(128) | `<instance>:<seq>` minted at activation — HT17/HT18 fence |
| `name` | varchar(512) | BPMN `name` |
| `status` | varchar(16) | state machine §3 |
| `assignee` | varchar(255) | current assignee (NULL = unclaimed) |
| `owner` | varchar(255) | delegation owner (set while DELEGATED) |
| `candidate_users` | text[] | resolved at creation |
| `candidate_groups` | text[] | resolved at creation |
| `priority` | int | 0–100 |
| `due_date` | timestamptz | nullable |
| `follow_up_date` | timestamptz | nullable |
| `local_variables` | jsonb | task-local vars, redacted-sensitive names excluded (same rule as snapshot `sensitive`) |
| `version` | int | optimistic-concurrency counter, ++ on every transition |
| `created_at` | timestamptz | |
| `claimed_at` | timestamptz | first successful claim |
| `assigned_at` | timestamptz | last assign/transfer |
| `completed_at` | timestamptz | |
| `cancelled_at` | timestamptz | |
| `cancel_reason` | text | e.g. `INSTANCE_TERMINATED`, `TIMER_BOUNDARY`, `MIGRATION` |
| `idempotency_key` | varchar(320) | `<instance>:<activity_instance_id>` — unique per (deployment, instance, activity) |

Indexes: `(deployment_id, tenant_id, status, priority DESC, created_at)`
for todo/inbox queries; `(deployment_id, instance_id)` for instance
cascade; unique `(deployment_id, instance_id, activity_instance_id)` —
a re-entered node mints a new activity id and therefore a NEW task row
(HT17), while a duplicate creation for the same activity is impossible
(HT13 orphan protection).

Auxiliary tables (same migration):

- `human_task_comment(task_id, seq, author, body, created_at)` —
  append-only comment log (HT24 history).
- `human_task_identity_link(task_id, kind USER|GROUP, value, created_at)` —
  runtime identity links added after creation (SF03-B Identity Links).
- `human_task_history(task_id, seq, from_status, to_status, actor,
  detail_json, at)` — the durable status-transition log; the audit
  spool's `TASK_*` events are the *projection*, this table is the
  queryable record.

Task-local variables: `local_variables` JSONB holds typed values encoded
with the same `snapshot_values` codec the instance snapshot uses, so a
suspend/resume round-trip is byte-identical. `@sensitive`-marked process
variables are never copied into task variables implicitly; a task-local
variable is created only by explicit API write (SF03-B) — HT10 isolation
is structural: task vars live on the task row, never merge into process
variables on complete (documented non-goal: no implicit propagation;
process-side mapping is an explicit `<q:ioMapping>` concern later).

## 3. State machine (ADR-fixed, no arbitrary transitions)

```
                 assign(unassigned→assignee)   claim(candidate→assignee)
        ┌──────────┐   ┌──────────────────┐   ┌──────────────────┐
        │  OPEN    │──▶│    ASSIGNED      │──▶│    CLAIMED*      │
        │(no owner)│   │ (assignee set,   │   │ (assignee=caller,│
        └──────────┘   │  not yet worked) │   │  owner=assignee) │
             │         └──────────────────┘   └────────┬─────────┘
             │                │  transfer               │ delegate
             │                ▼                          ▼
             │         ┌──────────────┐          ┌─────────────┐
             │         │  TRANSFERRED │          │  DELEGATED  │
             │         │(assignee=new,│          │(assignee=   │
             │         │ owner=prev)  │          │ delegate,   │
             │         └──────────────┘          │ owner=orig) │
             │                                   └──────┬──────┘
             │                                          │ resolve
             ▼                                          ▼
        ┌──────────────────────────────────────────────────────┐
        │  COMPLETED  (terminal)   CANCELLED  (terminal)        │
        └──────────────────────────────────────────────────────┘
```

Simplification adopted over Flowable's implicit model: `CLAIMED` and
`TRANSFERRED` are **not separate stored states** — they are `ASSIGNED`
with `owner`/`claimed_at` bookkeeping, because the permission rules only
distinguish "who may act" (assignee/owner/candidates), not how the
assignee got there. The stored `status` set is therefore:

- `OPEN` — created, no assignee. Claimable by candidate users/groups.
- `ASSIGNED` — assignee set (by creation `assignee`, `assign`, `claim`,
  or `transfer`). `owner` non-NULL ⇒ delegation in flight (DELEGATED is
  `ASSIGNED` + `owner` set — the "委托中" state the spec requires).
- `COMPLETED` / `CANCELLED` — terminal.

Every mutating operation is `UPDATE human_task SET ..., version =
version + 1 WHERE task_id = $1 AND version = $expected AND status IN
(<legal source states>)` — one winner under concurrency (HT04), and the
`version` the API returns is the post-write value (HT24 optimistic
concurrency).

Legal transitions (enforced in the store, not just the API):

| op | from | effect |
|---|---|---|
| `claim` | OPEN, or ASSIGNED-with-no-work-done | assignee=caller, owner=NULL, claimed_at=now |
| `unclaim` | ASSIGNED (claimer only) | assignee=NULL→OPEN |
| `assign` | OPEN/ASSIGNED | assignee=target (no owner change unless delegate) |
| `transfer` | ASSIGNED | assignee=new, owner=previous assignee (原处理人权限撤销 — HT09) |
| `delegate` | ASSIGNED | owner=assignee, assignee=delegate (委托中) |
| `resolve` | ASSIGNED+owner set | assignee=owner, owner=NULL |
| `complete` | ASSIGNED, actor==assignee (or owner rules) | →COMPLETED + flow resume (§5) |
| `cancel` | OPEN/ASSIGNED | →CANCELLED + reason (instance terminal, boundary, migration) |

`complete` on a DELEGATED task: only the *delegate* (current assignee)
or the owner may complete — never a third party (HT05).

## 4. Where task rows are written — the step commit

The engine's single commit primitive (`sutra_persistence::step`,
SF02-03 doc) already writes snapshot + `waiting_event` + timers +
aliases + outbox + inbox-dedup + audit barrier in ONE transaction. The
managed-task row joins that transaction as a new step input:

- **Park (task creation):** when the executor parks at a managed
  `userTask`, the suspend commit writes `human_task` (status OPEN or
  ASSIGNED per resolved `assignee`) + resolves nothing else — atomic
  with the snapshot that carries `wait_activity[node] =
  activity_instance_id`. Crash before commit ⇒ no task, no park (HT13:
  no orphan task without its wait).
- **Resume (task completion):** the task-complete API runs the ordinary
  resume path — claim instance → load snapshot → executor resume with
  `satisfied_wait_node = task.node_id` → the SAME step commit writes
  `human_task.status=COMPLETED, completed_at, version+1` **and** the
  advanced snapshot + resolved `waiting_event` + outbox/audit. One
  transaction ⇒ "task completed but resume lost" is impossible (HT14),
  and a failed commit rolls back BOTH (no ghost completion).
- **Cancel:** instance terminal / interrupting boundary / migration
  failure-commit writes `human_task.status=CANCELLED, cancel_reason`
  in the same step that resolves the wait — HT15/HT16 consistency is
  structural, not best-effort.

The `idempotency_key = <instance_id>:<activity_instance_id>` makes
task creation replay-safe: a resumed-then-reparked same activity cannot
double-insert (unique constraint), and HT18's "late request for the old
activity" resolves to a *different* `activity_instance_id` ⇒ different
task row ⇒ the stale request hits a CANCELLED/COMPLETED task or no task
at all, never the new one.

## 5. Identity & authorization (SF03-C, designed here, enforced in SF03-B/C)

- **Principal** comes from the transport auth context (existing
  apikey/bearer/OIDC → `sutra.identity` principal), never from request
  body fields. A new `sutra-identity-spi` crate defines
  `IdentityProvider { user_groups(principal), tenant_of(principal) }`;
  the assembly wires a default provider that maps the authenticated
  principal name and consults a configurable group directory. Request
  bodies carry NO actor field — the API ignores/rejects one.
- **Tenant isolation:** every task query is `deployment_id + tenant_id`
  scoped; the tenant comes from the authenticated principal's tenant
  claim, default-deny cross-tenant (HT11).
- **Authorization rules** (enforced in the store's conditional UPDATE,
  so they hold under concurrency):
  - claim: caller ∈ candidate_users ∪ (users of candidate_groups) ∪
    existing assignee; task must be OPEN (or ASSIGNED-unclaimed semantics
    per §3).
  - complete/delegate/resolve: caller == assignee (or owner for resolve).
  - assign/transfer: caller == assignee or a task-admin role.
- **Channel bypass:** a managed `userTask` has no `q:source`, so no
  inbound message can satisfy it — the only completion path is the task
  API (HT21). Channel-driven `userTask` keeps its existing path; the
  load-time mutual-exclusion rule (§1.1) makes "both paths" impossible.

## 6. Events & history (SF03-E)

Audit-spool events (the reliable projection, V207 column reused where
node-scoped): `TASK_CREATED`, `TASK_ASSIGNED`, `TASK_CLAIMED`,
`TASK_UNCLAIMED`, `TASK_DELEGATED`, `TASK_RESOLVED`, `TASK_COMPLETED`,
`TASK_CANCELLED` — each carrying `task_id`, `instance_id`,
`activity_instance_id`, `node_id`, actor, and `task.version` post-write.
(`TASK_UNCLAIMED` is additive to the spec's seven: ASSIGNED→OPEN is none of
the listed types, and the projection stays honest rather than reusing
`TASK_ASSIGNED`.) Event id = `<task_id>:<seq>` where seq is the post-write
`task.version` — identical to the `human_task_history` seq the same commit
wrote; idempotency key = the same string — a replayed transition emits
nothing new (the store's version guard already dropped the duplicate
write).

**Implemented (SF03-E):** `sutra-engine/src/task_audit.rs` is the single
emitter. It runs ONLY after the mutation's commit — step commits return a
`StepTaskOutcome` (created ids + applied `TaskTransition`s) and the cancel
sweeps return their transitioned rows, so events are projected from
committed state, never intent. Journal seqs come from the
`human_task_event_seq` counter (V1502), allocated from
`TASK_EVENT_SEQ_BASE = 1_000_000_000` upward — a band the executor's
per-instance counter cannot reach, so `(deployment_id, instance_id, seq)`
can never collide across the two writers. Emission points: `commit_park` /
`repark_commit` (creates + non-task cancel sweeps), `terminal_step` and
`commit_failed` (sweeps + the completing flip), and every task-API
transition. Sink is `"sql"` like all engine-written events; a projection
failure is logged, never fails the already-committed mutation.

`human_task_history` is the durable queryable log written in the SAME
step transaction as the task UPDATE — audit spool remains the cross-
store reliable trail; neither is the sole authority (the row itself is).

## 7. Deferred / non-goals (explicit)

- **SF04:** dynamic MI add/remove, 会签/或签 voting, per-instance variable
  fan-out — the task entity's `activity_instance_id` is the hook, but no
  MI-task runtime is built now.
- **SF05:** reject-to-node, arbitrary execution migration — `cancel`
  exists only for terminal/boundary/migration causes.
- Task→process variable write-back on complete (explicit ioMapping later).
- Flowable REST path compatibility — the API is `/sutra/tasks/*`, our own.
- `waiting_event` is NOT extended: the task row + snapshot `waitAct`
  bindings cover identity; a `kind='TASK'` waiting_event row is still
  written so the existing wait listing/resume machinery is unchanged
  (the task row is the richer projection, not a replacement).

## 8. HT-acceptance mapping (preview)

| HT | mechanism |
|---|---|
| HT01 create on start | §4 park commit |
| HT02/03/04/05 | §3 transitions + §5 rules, version-guarded UPDATE |
| HT06/07 | §4 resume-in-same-tx; repeat complete hits terminal guard |
| HT08/09 | delegate/resolve/transfer transitions |
| HT10 | `local_variables` isolation §2 |
| HT11 | tenant scoping §5 |
| HT12 | durable row survives restart (engine DB) |
| HT13/14 | single step commit §4 |
| HT15/16 | cancel in terminal/boundary commit §4 |
| HT17/18 | `activity_instance_id` uniqueness §2/§4 |
| HT19 | `process_version` column + deployment pin |
| HT20/21 | §1.1 mutual exclusion + untouched channel path |
| HT22 | audit spool already durable+replayed (SF02) |
| HT23 | crash-consistency = step-commit atomicity §4 |
| HT24 | history table + version + paged queries §6 |

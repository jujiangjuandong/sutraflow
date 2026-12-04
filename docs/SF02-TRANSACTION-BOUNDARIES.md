# SF02-03 — Transaction Boundary Analysis

How SutraFlow persists execution state today, where the commit boundaries
are, and what SF03 human tasks must join atomically. Source of truth:
`rust/crates/sutra-engine/src/bridge.rs` (header comment is authoritative),
`rust/crates/sutra-persistence/migrations/`, `executor.rs` suspend/resume.

## 1. The step-commit primitive

All durable execution transitions go through **one step transaction** built
by `commit_step_with_timers_releasing_retiring_gated` (bridge.rs). A single
commit writes, atomically:

| Write | Table | Content |
|---|---|---|
| Instance snapshot | `instance_state` (`serialised` BYTEA, encrypted vars) | status, completed/waiting node sets, variables, coverage, retry counters, `terminal_at`, claim/heartbeat columns |
| Wait frontier | `waiting_event` | one row per parked wait `(deployment_id, instance_id, node_id)`, kind MESSAGE/TIMER, `timer_due_at`, `correlation_key` |
| Timer schedule | `timer_schedule` | durable timer waits for the dispatcher |
| Alias index | `alias_index` | correlation aliases, `live` flag, unique-live partial index |
| Outbox | `outbox_entry` | emissions produced by the pass (next_attempt_at, retry metadata) |
| Inbox dedup | `inbox_seen` | dedup keys recorded by `record_seen`, flushed in the *same* step tx — "the record exists iff the step committed" |
| Audit (pre-commit barrier) | audit spool → `sutra_audit.audit_event` | the step's events are fsync'd to the spool and drained **before** `COMMIT`; a spool that cannot sync fails the commit and the delivery is retried — audit can never claim a step the DB didn't take |

Ordering guarantee (bridge.rs header): the commit happens-before the
channel reply, so a client ACK implies durability.

## 2. The three transition shapes

- **park** (instance reaches wait frontier): encode suspended snapshot +
  persist instance + record waits — ONE transaction. Observed live:
  `instance parked (snapshot + waits + timers + aliases + outbox in one step)`.
- **relay/resume** (message/timer satisfies a wait): claim → load snapshot →
  peek resume keys → resume pass → then ONE of:
  - `commit_complete`: instance row **retained** as COMPLETED (`terminal_at`),
    waits resolved, aliases retired, outbox enqueued — one tx;
  - re-park: same shape as park — one tx.
  Terminal retention: completed rows are later removed by the retention
  policy (PAR-010 showed both `instance_state` and `alias_index` rows gone
  minutes after completion; audit DB is the durable history).
- **failure**: fatal step → `INSTANCE_FAILED` snapshot (`failure_code` +
  detail persisted in the snapshot itself, round-tripped verbatim) — same
  single-commit discipline.

Failure handling around the commit:

- `commit_riding_out_outage`: a step whose commit fails *only* because the
  DB is unreachable is retried within `SETTLE_RETRY_BUDGET`, because data-task
  writes are autocommitted and cannot be undone — giving up would double-run
  them on redelivery.
- Commit outcome ambiguity is resolved from the transaction status via the
  lane's audit attempt tracker (`PREPARED` markers record the tx id before
  commit).
- Test hooks exist for the exact SF03 fault-injection points:
  `crash_after_commit` (commit returned, outcome marker lost) and a kill
  point **between the audit sync and the step commit** — HT13/HT14/HT22/HT23
  can drive these without new instrumentation.

## 3. What this means for SF03 human tasks

Requirement mapping:

| SF03 requirement | Verdict against current architecture |
|---|---|
| Task creation atomic with activity entry + persisted wait | **Feasible in-model**: today a channel-bound `userTask` already creates its `waiting_event` row inside the park tx. A managed human task must write its task row **in that same step tx** — the step commit is the single place all durable writes already converge, so this is an extension of the existing primitive, not a new protocol. |
| Task completion + flow resume in one transaction | **Mostly feasible**: the resume step is already one tx (claim→resume→commit_complete/re-park). Task state transition (complete/cancel + version bump) must join *that* tx — i.e., the human-task store needs a `commit_step` participant like waits/aliases/outbox already are. If a future constraint forbids it, the fallback the mandate allows is a persisted command row + explicit pending state inside the same tx family — never "completed" before resume is durable. |
| No ghost completion | Already structurally supported: the audit barrier runs *before* commit; a failed audit sync fails the commit; `commit_riding_out_outage` handles lost-commit-ack ambiguity via tx-status resolution. HT14 fault injection has hooks. |
| Task cancel on process termination | `commit_complete` already resolves waits + retires aliases in the terminal tx; task cancellation joins the same write set (plus timer cleanup via `timer_schedule`). |
| Audit authority | Audit DB is a *projection* via the spool; `instance_state`/`waiting_event`/task tables remain authoritative — matches SF03-E's "no dependence on async audit for current state". |

### Gaps SF02-B/SF03 must close

1. `waiting_event` PK `(deployment_id, instance_id, node_id)` cannot hold
   two waits at one node — human tasks need `activity_instance_id` in the
   key (ADR-SF02-02 §3.1) **before** per-iteration or same-node-concurrent
   tasks exist.
2. MI-of-wait-state currently parks once, forever (PAR-011) — must become
   per-iteration waits or an explicit `INSTANCE_FAILED` diagnostic.
3. Subprocess-scoped waits bypass silently (PAR-009) — must be honored or
   rejected at deploy; human tasks will sit in subprocess scopes.
4. Task row must participate in `commit_step` — requires the persistence
   step API to accept an additional write set (task insert/update/cancel),
   which is a contained change to `bridge.rs` + `sutra-persistence`, not an
   architectural break.

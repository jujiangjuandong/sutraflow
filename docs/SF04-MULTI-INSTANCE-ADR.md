# ADR-SF04-01 — Multi-Instance Execution Semantics

Status: **ACCEPTED / IMPLEMENTED** (SF04-A decision; SF04-B implementation; SF04 Closure verification in progress)
Date: 2026-12-09; implementation evidence updated 2026-12-28
Evidence: `docs/FLOWABLE8-PARITY-MATRIX.md` §D, `docs/ENGINE-GAP-ANALYSIS.md`
§P0-MI, `docs/SF02-EXECUTION-IDENTITY-ADR.md`,
`rust/crates/sutra-executor/src/executor.rs`,
`rust/crates/sutra-persistence/migrations/shipped/core/waitstate/V801__waiting_event.sql`,
`tests/flowable8-parity/` (PAR-010, PAR-011)

Reference behavior: Flowable `8.0.0` @ `0779d68e5a3385b74d8acb8bc37901ff54513249`.

## 1. Problem

`Node::MultiInstance` exists in the model (`sutra-bpmn/src/model.rs:581`) with
`sequential`, `loop_cardinality`, `loop_data_input_ref`, `input_data_item`,
`completion_condition` — but execution is a single serial `for` loop
(`executor.rs:4235` `run_multi_instance`) that calls `run_inner_activity`
inline per iteration:

- `sequential` is parsed (`model.rs:585`) and then **dropped** — the
  `Node::MultiInstance` arm destructures with `..` (`executor.rs:1613`) and
  `run_multi_instance` takes no `sequential` parameter. Parallel MI is
  silently serialized (PAR-010 records 3+2 `NODE_ENTERED` events but they are
  sequential in time, not concurrent executions).
- No `nrOfInstances` / `nrOfActive` / `nrOfCompleted` variables — Flowable
  exposes all three inside the MI scope.
- The loop item (`input_data_item`) and `loopCounter` are written into the
  **shared** variable context (`executor.rs:4252-4261`) — there is no
  per-iteration variable isolation; a parallel iteration could observe
  another's item.
- `execute_inner` accepts only ServiceTask / ScriptTask / ManualTask /
  CallActivity / SubProcess; `UserTask` and every wait-capable node hit the
  fatal arm — MI over a waiting activity **fails closed at load**
  (`SUTRA.CONFIG.BPMN.UNSUPPORTED_ELEMENT`, PAR-011). This is honest but is
  the single biggest Flowable-parity gap in section D.
- `waiting_event` PK is `(deployment_id, instance_id, node_id)`
  (V801) — **one wait per node per instance**. The snapshot frontier
  `waiting_nodes: Vec<String>` and `wait_activity: node_id → aii` map are
  likewise node-keyed 1:1. Two concurrent iterations parked at the same
  inner node cannot be represented today.

SF04 must deliver real concurrent MI executions — including MI over
wait-capable activities (the MI human task is the SF03/SF04 junction) —
without creating a second, unreconcilable execution state machine.

## 2. Flowable 8 reference semantics (what parity requires)

For a `multiInstanceLoopCharacteristics` on activity A with inner activity B:

1. **Parallel MI** (`isSequential=false`): on entering A, Flowable creates N
   concurrent child executions of B (N = collection size or
   `loopCardinality`), each with its own `executionId` and its own
   `activityInstanceId`. Each runs independently; B may be a wait state
   (userTask, receiveTask, timer) — each instance parks separately.
2. **Sequential MI** (`isSequential=true`): exactly one child execution of B
   is active at a time; the next is created only when the previous completes
   (or is terminated). Observable order is strictly serial.
3. **MI-scoped variables** (local to the MI scope, not visible outside):
   `loopCounter` (0-based per instance), the element variable
   (`inputDataItem` name, default `assignee`-style item), and the counters
   `nrOfInstances` (total), `nrOfActive` (running), `nrOfCompleted` (done).
   Flowable also exposes `nrOfCompleted`/`nrOfActive` updates as instances
   finish; `completionCondition` is a FEEL expression evaluated in MI scope
   **on each completion** — when true, remaining active instances are
   terminated and A completes.
4. **Completion**: A completes (and its outgoing flows fire) when the MI
   finishes — all instances done, or `completionCondition` satisfied, or
   (edge) zero iterations → completes immediately with nrOfInstances=0.
5. **Cancellation/termination**: terminating A or the process instance
   cascades to all child executions; each child leaves history.
6. **Boundary events / timers** on B apply **per instance** (N timers, N
   boundary scopes), not once for the MI.
7. **History**: each iteration produces its own activity instances
   (entered/left), visible as N historic activity instances of B.
8. **Dynamic add/remove** (`runtimeService.createChangeActivityState` /
   `deleteProcessInstance` partial moves) — SF05 scope, explicitly deferred.

## 3. Current Sutra model — what is reusable

The snapshot remains the single durable execution state
(`docs/SF02-TRANSACTION-BOUNDARIES.md`). Relevant existing machinery:

| Concern | Existing structure | Reusable for MI? |
|---|---|---|
| Per-activation identity | `activity_instance_id = <instance>:<activation_seq>` (SF02-B), minted per node activation, carried on TokenEvent/AuditEvent/snapshot `sutra.activationSeq` + `sutra.waitAct.<node>` | **Yes — this is the iteration identity.** Each MI iteration's inner activation already mints a distinct aii; what is missing is that the *wait frontier* cannot hold two waits at one node |
| Wait frontier | snapshot `waiting_nodes: Vec<String>` + `waiting_event` rows (PK node-keyed) + `wait_activity: node→aii` | Needs aii-keyed multiplicity (§4) |
| Resume dispatch | frontier-based: one `satisfied_wait_node` per resume; ghost-walk reconstructs joins | Needs per-(node,aii) satisfaction + MI join accounting |
| Parallel fan-out | `ExecutionState.work: VecDeque<String>` — multiple tokens per pass, but all ephemeral within one pass; durable fan-out only via distinct parked nodes | Parallel-gateway branches park at *different* nodes; MI needs N parks at the *same* node |
| Inclusive join | `inclusive_expected`/`inclusive_arrived` counters on gateway nodes | Pattern reusable for the MI completion join, but MI completion is counted by *activity completions*, not token arrivals |
| Human task | `human_task` row already carries `activity_instance_id` (SF03) | **Already aii-ready** — the task side needs no change once waits are aii-keyed |
| Loop item/counter | `ctx.variables[item_var]`, `loopCounter` written per iteration | Needs MI-local scope (§5) |

## 4. Design decision — how N waits at one node are represented

Two candidate representations were evaluated:

### Option A — synthetic per-iteration node ids (`Review#0`, `Review#1`)

At MI entry the executor registers N synthetic node ids; each iteration
parks under its own. Reuses the node-keyed PK unchanged.

**Rejected as primary**: every downstream consumer treats a frontier entry
as a *model node id* — `process.node(id)` lookups in resume Phase-2, boundary
`attached_to_ref` matching, `alias_index`/`correlation_key` correlation,
`human_task.task_definition_key` binding, audit `node_id`, coverage paths,
timer `attached_to_ref`. A synthetic id is not in the process model, so each
of those sites needs a synthetic→real resolution layer — a parallel identity
system, exactly what the "no second state machine" rule forbids. It also
leaks synthetic ids into history and the admin wait listing.

### Option B — activity-instance-keyed waits (recommended)

The wait frontier becomes a set of **(node_id, activity_instance_id)** pairs
instead of node ids. Concretely:

- `waiting_event` gains `activity_instance_id VARCHAR(...) NULL` (new
  migration; NULL = legacy/pre-SF04 row, treated as "the node's only wait").
  PK becomes `(deployment_id, instance_id, node_id, activity_instance_id)`
  with a COALESCE sentinel for NULL, or a generated column — migration detail
  for implementation, not semantics.
- Snapshot `waiting_nodes` entries become `{node_id, activity_instance_id}`
  (snapshot format version bump; read-old/write-new migration on resume).
  `wait_activity` generalizes from `node→aii` to `node→set<aii>` (or the
  pair list subsumes it).
- Resume dispatch: a satisfied wait names `(node_id, aii)`; the ghost walk
  and Leave/Run routing key on the pair. A late message for iteration 0
  cannot satisfy iteration 1's wait — same protection SF02-B gave
  sequential re-entry, now per iteration.
- `human_task` already stores `activity_instance_id`; task completion
  resolves the wait by pair — no task-schema change.
- Boundary timers attached to the inner node arm **per parked pair** —
  `timer_schedule` gains the same aii discriminator (or a synthetic
  per-iteration host id derived deterministically from the pair).

**Why B over A**: node_id keeps meaning "the BPMN activity" everywhere —
history, audit, admin API, boundary matching, task definition binding all
stay truthful. The iteration discriminator is exactly what
`activity_instance_id` was created for in SF02-B; SF04 is the deferred
consumer that ADR-SF02-02 §6 anticipated ("waiting_event's activity column
… deliberately deferred … no current consumer needs them" — MI is that
consumer).

### Rejected — Flowable-style execution tree

A persistent parent/child execution tree is the "second state machine" the
constraints forbid. The snapshot+aii model expresses the same semantics
with one durable state.

## 5. MI-scoped state

Inside the MI scope (local, not visible outside — Flowable parity):

| Variable | Semantics |
|---|---|
| `loopCounter` | 0-based index of *this* iteration's activation |
| element var (`inputDataItem`, default per BPMN) | this iteration's collection element (parallel: fixed at fan-out; sequential: bound per step) |
| `nrOfInstances` | total iterations (collection size or cardinality), fixed at MI entry |
| `nrOfActive` | currently-running iterations |
| `nrOfCompleted` | finished iterations |

Implementation: an **MI runtime record** is persisted in the instance
snapshot under `sutra.mi.<miNodeId>`. Each iteration stores its index, its
activity-instance identity, typed scoped variables, and started/done/completed
flags. The record also stores the resolved total and real-completion count.
The `started` flag is backward-compatible (`serde(default)`) and ensures
`nrOfActiveInstances` includes an iteration while its inner activity's
expressions execute.

Collection elements are captured as typed values in each iteration record at
MI entry, rather than re-resolved by index on every activation. This keeps
the iteration input stable across suspend/resume and avoids depending on a
transient source variable remaining available after a park.

The MI scope shadows `loopCounter`, the configured `inputDataItem`, and
`nrOfInstances` / `nrOfActiveInstances` / `nrOfCompletedInstances`.
The record retains any pre-existing outer values (including explicit null)
and restores them, or removes newly introduced names, when the MI leaves.
Nested MI therefore restores its parent's scoped values instead of leaking
the inner MI's last iteration values.

Sequential MI is the same record with `max_active = 1`: iteration i+1 is
activated only when iteration i completes — preserving today's observable
serial order while gaining per-iteration identity, counters, and correct
behaviour for *waiting* inner activities (today impossible: the loop blocks
inside one pass).

## 6. Execution flow (parallel MI over a wait-capable inner)

1. Token reaches MI node A. Executor resolves cardinality/collection
   (existing `resolve_cardinality`/`resolve_collection`), creates the MI
   runtime record, and fans out: for each iteration it pushes the inner
   node's entry onto the work queue **with the iteration's aii pre-minted**
   and MI-scope variables installed.
2. Each iteration runs B independently. If B is synchronous, it completes
   inline and its completion decrements `nrOfActive`/increments
   `nrOfCompleted` in the record; `completionCondition` is evaluated after
   each completion.
3. If B parks (userTask/receiveTask/timer), the wait is recorded as
   `(B, aii_i)` — N rows in `waiting_event`, N entries in the snapshot
   frontier. The instance suspends with all N waits live.
4. A resume names `(B, aii_i)`: that iteration leaves B, its MI record
   updates, `completionCondition` re-evaluated. Other iterations' waits are
   untouched (they carry forward verbatim, like `prior_wait_activity` today).
5. When the record says done (all completed / condition true / zero
   iterations), A fires its outgoing flows **once** and the record is
   dropped. `NODE_LEFT` for A reports A's own aii (minted at A's activation).

Sequential MI: identical, except step 1 activates only iteration 0; each
completion activates the next. A `completionCondition` true after iteration
i terminates the MI exactly as parallel does.

## 7. Cancellation, boundary events, restart

- **Instance cancel / terminal**: `resolveAll`-equivalent sweep cancels every
  `(node, aii)` wait of the instance; MI record dropped with the snapshot;
  `human_task` sweep (SF03-C, HT15) already cancels by instance — it must
  also match aii-keyed waits (it keys on `activity_instance_id` already).
- **Interrupting boundary on B**: fires per parked pair — the boundary's
  own aii is minted per activation as today; cancelling one iteration
  terminates only that iteration's MI record entry (Flowable: boundary on
  the inner activity cancels that instance only).
- **Restart**: the MI record is inside the snapshot → survives suspend/
  resume/SIGTERM exactly like `waiting_nodes` does today. Reconstruction
  (ghost walk) must replay MI fan-out side-effect-free: ghost iterations
  mint **no** new aiis — they reuse the record's stored aiis (same rule as
  "reconstruction ghosts mint nothing" in SF02-B).
- **Late/duplicate messages**: correlation resolves `(node, aii)`; a relay
  for a terminated iteration's aii finds no WAITING row → refused, counted,
  never resumes a sibling iteration.

## 8. Explicit non-goals (this ADR)

- Dynamic add/remove sign (`createChangeActivityState`) — SF05.
- 会签/或签/顺序签 voting semantics beyond `completionCondition` — SF04-late;
  `completionCondition` is the only Flowable-sanctioned early-exit and is
  already modeled.
- MI over CallActivity/SubProcess fan-out depth — allowed by the same
  mechanism but verified per inner-kind; embedded subprocess MI waits keep
  the SF02-R02 explicit-failure posture until proven.
- LoopDataOutputRef / output collection — not modeled today; remains absent.

## 9. Decision closure and remaining question

- **Q1 — wait-frontier representation: RESOLVED.** Option B is implemented:
  `waiting_event.activity_instance_id` is part of the V806 primary key;
  the snapshot stores a node-to-ordered-AII-list binding under
  `sutra.waitAct.<nodeId>`. Pre-SF04 snapshots remain readable; the empty
  string is the legacy unscoped wait sentinel. PostgreSQL, MySQL/MariaDB and
  SQL Server migration scripts are present.
- **Q2 — collection element capture: RESOLVED.** The collection is resolved
  once at MI entry and each element is stored as a typed value in its
  iteration's `vars` record. The executor does not re-resolve the collection
  on each resumed iteration.
- **Q3 — legacy wait identity: RESOLVED.** V806 adds a non-null
  `activity_instance_id` with the empty-string legacy sentinel and expands
  the key to `(deployment_id, instance_id, node_id, activity_instance_id)`.
  Re-park reconciliation removes only a still-WAITING legacy sentinel row
  when the corresponding scoped wait is written; resolved legacy rows remain
  history.
- **Q4 — timer boundary per iteration: OPEN.** A dedicated design and probe
  are still required for `timer_schedule` identity per
  `(boundary, activity_instance_id)`, including restart and the HT16
  interrupting-timer/task consistency case. Do not claim per-iteration
  boundary-timer parity until this is implemented and verified.

## 10. Acceptance hooks (what "done" looks like)

- PAR-010 rerun: parallel MI shows N *concurrent* waits (not serial inline);
  sequential MI shows strict serial order — both with per-iteration aii.
- New PAR-012: MI userTask ×2 → two `human_task` rows, distinct aii,
  independent claim/complete; completing one leaves the other OPEN.
- PAR-013: sequential MI UserTask starts exactly one task per iteration.
- PAR-014: collection-driven parallel MI creates one task per element and
  preserves independent AII waits (19/19 PASS).
- PAR-015: live `nrOf*` counters drive `completionCondition`; early exit
  cancels remaining tasks and resolves their waits atomically (16/16 PASS).
- PAR-011/012 and RESTART-MI: MI UserTask identity, independent completion,
  and restart recovery are verified by committed evidence.
- Restart mid-MI: all parked iterations resume independently; zero orphan
  waits (HT23-style sweep extended to aii pairs).
- Cancel mid-MI: every iteration's task/wait swept in one commit.

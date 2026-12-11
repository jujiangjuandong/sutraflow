# ADR-SF02-02 — Execution & Activity Identity

Status: **proposed** (SF02-A deliverable; implementation is SF02-B scope)
Date: 2026-12-04
Evidence: `docs/SF02-PROBE-MATRIX.md`, `rust/crates/sutra-persistence`,
`rust/crates/sutra-executor/src/executor.rs`

## 1. Problem

SF03 human tasks, SF04 dynamic multi-instance, and SF05 execution migration
all need to name *which* activity instance they act on. Flowable 8.0.0 names
it `activityInstanceId` inside an `executionId` tree inside a
`processInstanceId`. SutraFlow today has only `instance_id` + BPMN `node_id`:

- `waiting_event` PK is `(deployment_id, instance_id, node_id)` — two
  concurrent waits at the **same** node cannot be represented (PAR-011 shows
  MI-userTask collapses to a single wait row).
- `InstanceSnapshot` persists `waiting_nodes: Vec<String>` and
  `completed_nodes: Vec<String>` — node ids only, no per-entry identity.
- Multi-instance iterations run inline in `run_multi_instance`
  (executor.rs:4096) with no per-iteration state at all (PAR-010/011).
- Channel resume correlates by `(deployment_id, node_id)` via
  `waiting_event`; a late message for a *previous* visit of the same node is
  indistinguishable from one for the current visit (PAR-005 passes only
  because visits are sequential, not concurrent).

Requirements (from the SF02 mandate): same node re-entered ⇒ distinct
identity; concurrent same-node activities distinguishable; identity stable
across restart; late messages cannot resume a newer round; supports future
MI add/remove and legal execution-state migration; **must not** create a
second, unreconcilable execution state machine beside the Token/snapshot
model; **must not** use bare `node_id` as the human-task identity.

## 2. Current model (what exists and is reusable)

| Concern | Existing structure | Reusable for identity? |
|---|---|---|
| Process instance | `instance_id` (UUID) + `instance_state` row + `InstanceSnapshot` | Yes — this is `process_instance_id` |
| Deployment pin | `deployment_id` on every row + snapshot | Yes — version isolation already exists (V1/V2) |
| Wait frontier | `waiting_event(deployment_id, instance_id, node_id, kind, …)` + snapshot `waiting_nodes` | Needs an activity-instance column |
| Token walk | ephemeral `ExecutionState.work: VecDeque<String>` per pass; durable state is the snapshot | Token itself is not durable — identity must live in snapshot + wait rows |
| History | `audit_event(instance_id, seq, event_type, node_id, …)` in `sutra_audit` | Needs `activity_instance_id` column for per-activity history |
| Correlation | `alias_index`, `correlation_key` on `waiting_event` | Unchanged |

Key property to preserve: **the snapshot is the single durable execution
state**. Identity must be *derived from and stored inside* that state —
never a parallel table the snapshot doesn't know about.

## 3. Proposed model — `activity_instance_id`

Introduce one new durable identifier, minted by the executor when a token
*activates* an activity (node entry), carried on the token through the pass,
and persisted wherever the activity can be observed later.

```
activity_instance_id := <instance_id>:<activation_seq>
```

- `activation_seq` is a per-instance monotonic counter, seeded from the
  snapshot (`sutra.activationSeq`, alongside the existing `audit_seq`
  pattern) and incremented on every node activation — including re-entries
  (PAR-005's second `TaskReview` gets seq N+1).
- Human-readable and orderable; no UUID table needed. Uniqueness is
  `(instance_id, activation_seq)` — globally unique because `instance_id` is.
- Deterministic across restart: the counter is in the snapshot, so a
  resumed instance continues the sequence; identity of *parked* activities
  is stable because it was written into `waiting_event` at park time.

### 3.1 Where it is stored

| Store | Change |
|---|---|
| `InstanceSnapshot` | `waiting_nodes`/`completed_nodes` become `(node_id, activity_instance_id)` pairs (or a parallel `activity_instances` map); new `activation_seq` counter. Snapshot codec version bump (v4→v5); old snapshots decode with `activity_instance_id = None` (legacy = node-id-only, exactly today's semantics). |
| `waiting_event` | Add `activity_instance_id VARCHAR(64)`; widen PK to `(deployment_id, instance_id, node_id, activity_instance_id)`. `NULL`/empty allowed for legacy rows during migration. This is what makes two concurrent waits at the same node representable. |
| `audit_event` | Add `activity_instance_id` column; emitted on `NODE_ENTERED`/`NODE_LEFT`/wait events. Gives per-activity-instance history for HT17/HT18. |
| Human task entity (SF03) | `activity_instance_id` is its execution-side foreign key — **the** correlation key for claim/complete/cancel, never `node_id` alone. |
| Timer schedule | Boundary timers already key off the host activity's wait row; carry `activity_instance_id` so a stale timer can't fire into a newer activation (HT16/HT18). |

### 3.2 Token-path changes (minimal)

- `ExecutionState.work` items become `(node_id, Option<activity_instance_id>)`
  or a small `TokenRef { node_id, activity_instance_id }`. Activation mints
  the id at node entry; the same id flows through the node's outgoing
  enqueue so the *wait row* and the *audit events* of one activation share
  identity.
- Parallel branches each carry their own id — two tokens at `TaskA` get
  distinct ids (today impossible: `waiting_event` PK forbids it).
- Reconstruction ghosts on resume get **no** id (they execute nothing); the
  live re-entry injects the id read back from `waiting_event`/snapshot —
  this is what makes identity restart-stable.
- Loop re-entry (PAR-005) mints a fresh id per lap; a message correlated to
  lap-1's id cannot satisfy lap-2's wait (the relay matches on
  `activity_instance_id`, falling back to `node_id` only for legacy rows).

### 3.3 Scope identity

Subprocess/MI scope is *not* a new state machine — it is an
`activity_instance_id` on the scope node plus a `parent_activity_instance_id`
recorded in the snapshot's activity table. Children resolve variables/waits
through the parent chain exactly as tokens already nest `ExecutionState`
today. This also gives SF05 a legal migration target: migrate = rewrite the
snapshot's activity table + wait rows atomically in one step commit.

## 4. Mapping to Flowable 8.0.0 vocabulary

| Flowable | SutraFlow proposal | Notes |
|---|---|---|
| `processInstanceId` | `instance_id` | exists |
| `deploymentId` / process definition version | `deployment_id` (pin) | exists; V1/V2 isolation already proven |
| `executionId` | *not adopted* — the token walk has no durable per-execution tree; `activity_instance_id` + snapshot activity table covers the observable needs without reintroducing ACT_RU_EXECUTION semantics | deliberate divergence, documented |
| `scopeExecutionId` / `scope_id` | `parent_activity_instance_id` chain in snapshot | covers subprocess/MI scope |
| `activityInstanceId` | `activity_instance_id` | new, §3 |
| `activityDefinitionKey` | BPMN `node_id` (+ `process_id`) | exists |
| `parentExecutionId` | `parent_activity_instance_id` | new |
| `activationId` (async/job) | not needed — SutraFlow has no job executor; timer waits already carry `timer_due_at` | N/A |

## 5. Consequences & explicit non-goals

- **No second state machine**: identity is metadata *inside* the existing
  snapshot + wait rows; reconciliation is structural (same rows, same
  transaction — see SF02-03 doc).
- PAR-009 (subprocess wait bypass) and PAR-011 (MI-userTask infinite park)
  are *prerequisites*, not solved by this ADR: scope-aware waits and
  per-iteration MI waits must exist before `activity_instance_id` has
  anything to name. PAR-010's missing per-iteration audit is fixed by the
  same mechanism.
- Legacy snapshots/wait rows decode with `activity_instance_id = NULL`;
  relay falls back to node-id matching for them (today's behavior), so
  in-flight instances survive the upgrade.
- Out of scope: Flowable's full execution-tree queries, async continuations,
  migration APIs — SF05 territory.

## 6. Implementation status (SF02-B)

Shipped in `agent/sf02-b-wait-scope-identity`:

- `activity_instance_id = <instance_id>:<activation_seq>` minted per node
  activation in `run_node` / `run_inner_activity`; carried on `TokenEvent`,
  `AuditEvent` (JSONL spool key `activityInstanceId`, OTel attribute
  `activity_instance_id`, SQL column `audit_event.activity_instance_id` —
  migration V207), `InstanceSnapshot` (`sutra.activationSeq` high-water +
  `sutra.waitAct.<nodeId>` per-wait bindings), and `SuspendedInstance`.
- Loop wrappers (multi-instance / standard loop) mint no id of their own;
  each iteration mints one and reports its own `NODE_ENTERED`/`NODE_LEFT`
  (PAR-010's missing per-iteration audit). Reconstruction ghosts mint
  nothing.
- A satisfied wait's `NODE_LEFT` reuses the `activity_instance_id` the park
  bound, so enter/leave name the same activity across suspend/resume.

Deferred, deliberately:

- `waiting_event.activity_instance_id` + widened PK (§2 table): no current
  consumer needs it — two concurrent waits at one node remain impossible,
  and relay fencing reads the snapshot's `sutra.waitAct.*` bindings, which
  are authoritative for resume. The column lands with the first feature
  that stores per-activity wait rows (SF03's task table has its own
  identity columns; a same-node concurrent wait would force it sooner).
- `parent_activity_instance_id` scope chains (§3.3): recorded as future
  work; MI/subprocess scope identity is currently implicit in the snapshot
  nesting, sufficient for SF02-B's probes.

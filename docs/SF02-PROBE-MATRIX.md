# SF02-01 Semantic Probe Matrix — PAR-002 … PAR-011

Dual-engine behavioral probes: **Flowable 8.0.0** (`flowable-rest:8.0.0`, H2,
`http://127.0.0.1:18081`) vs **SutraFlow** (`sutra-engine` release build,
PostgreSQL 16, `http://127.0.0.1:18080`). Same BPMN semantics on both sides;
each scenario asserts normalized observations (wait node, terminal state,
history/audit sequence, variable scope, execution counts) — not HTTP shapes.

Driver: `tests/flowable8-parity/runners/sf02_probes.py` (+ `lib_probe.py`).
Fixtures: `tests/flowable8-parity/fixtures/par00X-*.bpmn20.xml` (Flowable) and
`sutra-packages/par00X-*/` (SutraFlow `.sutra` packages, codec-less JSON
channels, dev-only apikey). Evidence: `tests/flowable8-parity/evidence/par-*.{json,log}`.

Run: `python3 runners/sf02_probes.py [PAR-002 …]` — exit 0 only if every check
passes. A FAIL check is a **recorded divergence**, not a harness error.

## Results (latest run per scenario, 2026-12-11, engine @ `0d8d7bf` — post-SF04-B; PAR-009…011 re-verified live, identical verdicts for PAR-002…008 to the 2026-12-04 post-SF02-B run)

| Probe | Semantics | Flowable 8.0.0 | SutraFlow | Verdict |
|---|---|---|---|---|
| PAR-002 | Single wait + resume; XOR fork both branches | PASS | PASS | **PARITY** |
| PAR-003 | Parallel fork + join (join holds until both) | PASS | PASS | **PARITY** |
| PAR-004 | Inclusive fork + join, both-taken and single-taken | PASS | PASS | **PARITY** |
| PAR-005 | Same node entered twice (loop re-entry) | PASS | PASS | **PARITY** |
| PAR-006 | Two parallel waits, no join — both ends reached | PASS | PASS | **PARITY** |
| PAR-007 | Interrupting timer boundary cancels host wait | PASS | PASS | **PARITY** |
| PAR-008 | Non-interrupting timer boundary — both paths execute | PASS | PASS | **PARITY** |
| PAR-009 | Wait inside embedded subprocess scope | PASS | explicit `INSTANCE_FAILED` `SUTRA.DISPATCH.WAIT.UNSUPPORTED_CONTEXT` | **EXPLICIT-UNSUPPORTED** (was silent bypass — fixed SF02-B) |
| PAR-010 | Parallel + sequential multi-instance | PASS (3+2 execs) | PASS (3+2 `NODE_ENTERED`, distinct `activity_instance_id` per iteration) | **PARITY** |
| PAR-011 | Multi-instance userTask | PASS (2 tasks) | PASS (2 per-iteration tasks under distinct `activity_instance_id`, sequential ordering verified in PAR-013) | **PARITY** (was EXPLICIT-UNSUPPORTED — resolved SF04-B) |

10/10 scenarios pass or fail explicitly. SF04-B multi-instance execution
resolved the last MI divergence: PAR-011 now runs real per-iteration
managed tasks (evidence `par-011-20261211-164550-89e9d14d.json`, 11/11).

## Divergences

### D1 — RESOLVED (explicit failure): waits inside embedded subprocess scopes

*Pre-SF02-B behavior (recorded):* the `<q:source>` binding inside the
subprocess was treated as inert — `run_embedded_sub_process` discards the
sub-state's wait frontier on return, so `InnerWait` "completed" instantly
and the instance parked at the parent wait. Silent bypass.

*Root cause:* `run_embedded_sub_process` (and the transaction / event /
callActivity-inline runners) run inner nodes on a sub-`ExecutionState`
whose `waiting`/`timer_waits` are dropped when the runner returns — nothing
can park inside a scope.

*SF02-B fix:* `ensure_scope_drained` (executor.rs) fails the pass with
`SUTRA.DISPATCH.WAIT.UNSUPPORTED_CONTEXT` when a scope runner returns with
parked waits or armed timers — verified live: PAR-009 now produces
`INSTANCE_FAILED` with the diagnostic naming `InnerWait`, inbound refused
HTTP 500 + dead-letter log, no silent bypass. Scoped waits remain
**unsupported** (true scope-aware suspend is future work); they now error
explicitly per the SF02-01 rule. Same guard applied to transaction,
event sub-process, and inlined callActivity scopes.

### D2 — RESOLVED: Multi-instance per-iteration activity identity (PAR-010)

*Pre-SF02-B behavior (recorded):* `run_multi_instance` looped
`execute_inner` inline — `sequential` was parsed but unused, and audit
showed zero `NODE_ENTERED` events for `MIPar`/`MISeq`: no per-iteration
activity identity to suspend, resume, cancel, or migrate.

*SF02-B fix (`activity_instance_id`, SF02-02 ADR):* every node activation
mints `<instance_id>:<activation_seq>`; loop wrappers mint none — each
iteration mints its own via `run_inner_activity`, which reports the
iteration's `NODE_ENTERED`/`NODE_LEFT` (suppressed for reconstruction
ghosts). The id rides `TokenEvent` → `AuditEvent` → the audit spool
(`activityInstanceId`), the OTel log attribute, the SQL column
(`audit_event.activity_instance_id`, migration V207), the instance
snapshot (`sutra.activationSeq` high-water + `sutra.waitAct.<nodeId>`
per-wait bindings), and `SuspendedInstance`. Verified live: PAR-010 now
records `NODE_ENTERED:MIPar` ×3 and `NODE_ENTERED:MISeq` ×2, each with a
distinct `activity_instance_id`, matching Flowable's 3+2 historic
activities. The par010 package audits with `events="all"` — Flowable's
historic-activity granularity; the default `events="points"` scope records
entry only at wait nodes by design.

*Resolved since (SF04-B, V806):* `waiting_event` now carries
`activity_instance_id` — concurrent waits at one node are keyed per
activation end to end (`WaitKey`, aii-fenced resolve SQL, snapshot
`wait_activity` multimap). `parent_activity_instance_id` scope chains
remain future work for SF05.

### D3 — RESOLVED (SF04-B): Multi-instance userTask (PAR-011)

*Pre-SF02-B behavior (recorded):* `multiInstanceLoopCharacteristics` on a
`userTask` was silently dropped by the loader (the `userTask` arm never calls
`wrap_maybe_loop`), producing a plain `Node::UserTask` that parked forever —
no `INSTANCE_FAILED`, no diagnostic, no timeout.

*SF02-B fix (superseded):* `reject_loop_characteristics` refused MI on
`userTask` at load time — explicit rejection instead of an infinite park.

*SF04-B resolution:* the loader now accepts `multiInstanceLoopCharacteristics`
on a `<q:task>`-bound `userTask` (channel-driven or unbound MI userTasks are
still refused — no completion path could scope to their iterations), and the
executor fans out one activity instance + one managed task per iteration.
PAR-011 verifies parallel MI userTask ×2 end-to-end: two OPEN tasks under
distinct `activity_instance_id`s, per-iteration claim/complete, terminal
after both (evidence `par-011-20261211-164550-89e9d14d.json`, 11/11).
Sequential ordering is covered by PAR-013 (`docs/SF04-PROBE-MATRIX.md`).

*Flowable reference:* parallel MI userTask ×2 produces two runtime tasks;
completing both ends the instance — now matched.

## Probe-harness notes (not engine divergences)

- Flowable REST requires `conditionExpression` bodies as `${expr}` with UEL
  syntax (`==`, single-quoted literals) — bare text is treated as a String
  literal and fails with "condition expression returns non-Boolean".
- Flowable REST `variables` must be a `RestVariable[]` array, not an object.
- `waiting_event` rows of `kind='TIMER'` (timer boundary nodes) are waits of
  a different kind; message-wait assertions filter `kind='MESSAGE'`.
- Historic end events have `activityType='endEvent'` — activity assertions
  must not filter to task-type activities only.
- Completed SutraFlow instances can lose both `instance_state` and
  `alias_index` rows to retention; fast-completing scenarios correlate via
  the audit DB (`audit_event.deployment_id`, `INSTANCE_STARTED`).
- Re-sealing a package under the same version mints a NEW deployment id
  while the old deployment stays active until drained — a changed package
  can keep being served by the stale deployment (observed: PAR-010's
  `events="all"` fix initially ran on the old `points`-scope deployment).
  Restart the engine (or let the old deployment drain) before re-probing a
  changed package.

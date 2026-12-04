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

## Results (latest run per scenario, 2026-12-04, post-SF02-B engine)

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
| PAR-010 | Parallel + sequential multi-instance | PASS (3+2 execs) | completes, but 0 per-iteration identity | **DIVERGENCE D2** (open — needs `activity_instance_id`) |
| PAR-011 | Multi-instance userTask | PASS (2 tasks) | deploy rejected `SUTRA.CONFIG.BPMN.UNSUPPORTED_ELEMENT` | **EXPLICIT-UNSUPPORTED** (was infinite park — fixed SF02-B) |

9/10 scenarios pass or fail explicitly; the only remaining behavioral
divergence is D2 (per-iteration MI identity), which is the core of the
SF02-02 `activity_instance_id` work.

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

### D2 — Multi-instance iterations have no per-iteration identity (PAR-010) — OPEN

Flowable: parallel MI ×3 and sequential MI ×2 each produce individually
addressable historic activity instances (3 + 2).

SutraFlow: `run_multi_instance` (executor.rs:4096) loops `execute_inner`
inline — `sequential` is parsed but unused. The whole MI completes inside one
pass; audit shows only `NODE_LEFT:Start`, `NODE_LEFT:End`,
`INSTANCE_COMPLETED` — **zero** `NODE_ENTERED` events for `MIPar`/`MISeq`.
There is no per-iteration activity identity to suspend, resume, cancel, or
migrate — the exact capability SF04 (dynamic MI add/remove) and SF05
(execution migration) require. Also note the completed instance's
`instance_state` row and `alias_index` row are both deleted by retention
before a post-hoc poll can correlate it; the audit spool is the only durable
correlation left (probe correlates via `audit_event.deployment_id` +
`INSTANCE_STARTED`).

### D3 — RESOLVED (explicit rejection): Multi-instance userTask (PAR-011)

*Pre-SF02-B behavior (recorded):* `multiInstanceLoopCharacteristics` on a
`userTask` was silently dropped by the loader (the `userTask` arm never calls
`wrap_maybe_loop`), producing a plain `Node::UserTask` that parked forever —
no `INSTANCE_FAILED`, no diagnostic, no timeout.

*SF02-B fix:* `reject_loop_characteristics` (loader.rs) refuses
`multiInstanceLoopCharacteristics`/`standardLoopCharacteristics` on
`userTask`, `receiveTask`, and `intermediateCatchEvent` at load time with
`SUTRA.CONFIG.BPMN.UNSUPPORTED_ELEMENT`. Verified live: the par011 package
is rejected at deploy with
`<bpmn:userTask> 'MIUser' … declares <bpmn:multiInstanceLoopCharacteristics>; looped userTask is not supported`.
Per-iteration MI user tasks remain unsupported pending `activity_instance_id`
(SF02-02); they now fail at package time instead of parking forever.

*Flowable reference:* parallel MI userTask ×2 produces two runtime tasks;
completing both ends the instance.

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

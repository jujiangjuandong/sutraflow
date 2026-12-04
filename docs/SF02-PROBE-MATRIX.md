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

## Results (latest run per scenario, 2026-12-04)

| Probe | Semantics | Flowable 8.0.0 | SutraFlow | Verdict |
|---|---|---|---|---|
| PAR-002 | Single wait + resume; XOR fork both branches | PASS 26/26 | PASS | **PARITY** |
| PAR-003 | Parallel fork + join (join holds until both) | PASS 15/15 | PASS | **PARITY** |
| PAR-004 | Inclusive fork + join, both-taken and single-taken | PASS | PASS | **PARITY** |
| PAR-005 | Same node entered twice (loop re-entry) | PASS 16/16 | PASS | **PARITY** |
| PAR-006 | Two parallel waits, no join — both ends reached | PASS 17/17 | PASS | **PARITY** |
| PAR-007 | Interrupting timer boundary cancels host wait | PASS 13/13 | PASS | **PARITY** |
| PAR-008 | Non-interrupting timer boundary — both paths execute | PASS 16/16 | PASS | **PARITY** |
| PAR-009 | Subprocess variable scope | PASS (see D1) | **FAIL 13/15** | **DIVERGENCE D1** |
| PAR-010 | Parallel + sequential multi-instance | PASS (3+2 execs) | **FAIL 12/14** | **DIVERGENCE D2** |
| PAR-011 | Multi-instance userTask | PASS (2 tasks) | **FAIL 7/10** | **DIVERGENCE D3** |

8/10 scenarios at parity; 3 recorded divergences, all in scope/identity
territory that SF02-B must close before SF03.

## Divergences

### D1 — Channel-bound wait inside an embedded subprocess is silently bypassed (PAR-009)

Flowable parks at `InnerWait` (userTask inside `<bpmn:subProcess>`), and a
completion variable (`innerSecret`) is stored on the **process-instance
execution** (`scope: "global"`, `executionId == processInstanceId` — verified
via `history/historic-variable-instances`). Variables completed inside a
subprocess therefore propagate to PI scope in Flowable 8.0.0.

SutraFlow: the instance never parks at `InnerWait`. Audit shows
`NODE_ENTERED:InnerWait` immediately followed by `NODE_LEFT:InnerScope` and a
park at the parent-scope `ParentWait`; `waiting_event` never contains
`InnerWait`. Posting to the inner channel returns HTTP 500 (no matching
wait). The `<q:source>` binding inside the subprocess is treated as inert —
consistent with the `CHANNEL.INERT` lint warning emitted for `par9-inner` at
package time, i.e. the binding is **known-inert at lint but not rejected at
runtime**: the wait node passes through silently instead of erroring.

Impact: any package that parks inside a subprocess scope loses the wait
entirely. Must be fixed (honor the wait) or rejected loudly at deploy before
SF03, since human tasks will live in exactly this position.

### D2 — Multi-instance iterations have no per-iteration identity (PAR-010)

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

### D3 — Multi-instance userTask parks forever instead of erroring (PAR-011)

Flowable: parallel MI userTask ×2 produces two runtime tasks; completing
both ends the instance.

SutraFlow: `Node::UserTask` is a wait-state, so the MI-wrapped userTask parks
the instance at `MIUser` (`INSTANCE_SUSPENDED`, `waiting_event` row kind
MESSAGE). There is no channel binding and no per-iteration fan-out — the
instance waits indefinitely with no `INSTANCE_FAILED`, no diagnostic code,
no timeout. This is the "silent skip" shape the SF02-01 requirements forbid:
an unsupported capability must surface an explicit error, not an
unterminated wait. SF02-B must make MI-of-wait-state either execute correctly
(per-iteration waits) or fail the instance with a diagnostic code at first
entry.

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

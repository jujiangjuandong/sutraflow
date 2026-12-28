# SF04 Probe Matrix — multi-instance scenarios (PAR-011 … PAR-015)

Status: **CORE MI SEMANTICS VERIFIED** — PAR-011 through PAR-015 and RESTART-MI
have committed PASS evidence from Flowable 8.0.0 vs sutra-engine + PostgreSQL 16.
PAR-014/015 were executed 2026-12-27; earlier probes retain their original run dates.
Implementation per
`docs/SF04-MULTI-INSTANCE-ADR.md` (ADR-SF04-01, option B: activity-instance-
keyed waits).

Fixtures: `tests/flowable8-parity/sutra-packages/par012-mi-user-par`,
`par013-mi-user-seq`, `par014-mi-coll`, and `par015-mi-cc` (SutraFlow
`.sutra` sources), with matching Flowable BPMN fixtures.
Driver: `runners/sf02_probes.py` PAR-012..PAR-015; restart verification:
`runners/restart_mi_check.py`.

| Probe | Scenario | Flowable 8 expected | SutraFlow observed | Status |
|---|---|---|---|---|
| PAR-012 | Parallel MI (`isSequential=false`, `loopCardinality=2`) over a `<q:task>` userTask | 2 concurrent runtime tasks under the MI activity; each independently claimable/completable; instance parks on both; completing one leaves the other OPEN; `nrOfInstances=2`, `nrOfActive`/`nrOfCompleted` track per completion | 2 `human_task` rows with **distinct** `activity_instance_id`s (`<iid>:2`, `<iid>:3`), both OPEN, both `tenant_id='parity'`; 2 aii-keyed `waiting_event` rows; completing iteration 0 leaves iteration 1 parked; completing both reaches End; audit shows `NODE_ENTERED:MIUser` ×2, single `NODE_LEFT` | **PASS 22/22** — latest regression evidence `par-012-20261227-034046-be417b21.json` |
| PAR-013 | Sequential MI (`isSequential=true`, `loopCardinality=2`) over a `<q:task>` userTask | exactly 1 active task at a time; iteration 2's task appears only after iteration 1 completes; strict serial order | exactly 1 parked iteration at a time; iteration 1's task/wait minted under a **new** aii only after iteration 0 completes; strict serial order; tenant anchor survives the resume/re-park | **PASS 17/17** — latest regression evidence `par-013-20261227-034049-c776235e.json` |
| PAR-014 | Collection-driven parallel MI (`loopDataInputRef` + `inputDataItem`, 3 elements) over a `<q:task>` userTask | one runtime task per collection element | 3 iterations fan out from `payload.items` (element bound as `item`, `loopCounter` implicit); 3 distinct aiis + managed tasks; completing two leaves the third parked; `NODE_ENTERED` ×3 / `NODE_LEFT` ×1 | **PASS 19/19** — evidence `par-014-20261227-033348-12e2f63a.json` |
| PAR-015 | Parallel MI (`loopCardinality=3`) + `completionCondition` `nrOfCompletedInstances >= 1` over a `<q:task>` userTask | first real completion satisfies the condition → MI leaves → the 2 still-parked iterations' runtime tasks are deleted; instance ends | same early-exit: live `nrOf*` counters published while the MI is open (not only at finalize); completing 1 of 3 tasks → terminal; wait rows resolved; tasks = 1 `COMPLETED` + 2 `CANCELLED` in the same terminal commit; `NODE_ENTERED` ×3 / `NODE_LEFT` ×1 | **PASS 16/16** — evidence `par-015-20261227-034040-91ab8543.json` |

## Restart-mid-MI verification (RESTART-MI)

`runners/restart_mi_check.py`: start PAR-013, complete iteration 0 (instance
parks at iteration 1 with the `MiRecord` in the snapshot), SIGTERM the engine,
restart, then complete iteration 1 → instance terminal, no residual waits,
single `NODE_LEFT:MIUser`. **PASS 14/14** — evidence
`restart-mi-20261211-164643-a50b4104.json`. Proves the `MiRecord`
(per-iteration aiis + typed scoped vars) and the `sutra.tenant` anchor
round-trip through the snapshot codec across a real process kill.

## Regression probes re-verified on the same build

| Probe | Result | Evidence |
|---|---|---|
| PAR-009 (subprocess wait, explicit-unsupported) | PASS 12/12 | `par-009-20261211-164558-7ee79e10.json` |
| PAR-010 (MI per-iteration identity) | PASS 14/14 | `par-010-20261211-164601-62f4badc.json` |
| PAR-011 (MI userTask, was EXPLICIT-UNSUPPORTED) | **PASS 11/11 — upgraded to PARITY** | `par-011-20261227-034044-59702deb.json` |
| HT suite (SF03 human-task probes) | 15/15 driver groups PASS | `ht*-20261211-1620*.json` |

## Bugs found and fixed by these probes

1. `Node::is_wait_state` did not recurse through `MultiInstance`/
   `StandardLoop` — an MI-wrapped userTask was classified sync-eligible and
   the pass failed "did not reach an end event" (PAR-012's initial HTTP 500).
   Fixed in `sutra-bpmn/src/model.rs`.
2. MI scoped vars were stored as canonical FEEL display strings and decoded
   through the value evaluator — string items decoded to `null` and any
   executor without a wired FEEL evaluator failed outright. Replaced with a
   typed JSON round-trip (`mi_value_to_json`/`mi_json_to_feel` in
   `sutra-executor/src/variables.rs`); temporals keep their type via a tag
   object, functions/ranges degrade to canonical strings per the
   `SnapshotValue` contract.
3. Tenant anchor lost on plaintext re-park: `sutra.keyId` is only emitted
   for encrypted snapshots, so an MI iteration resumed from a plaintext
   snapshot parked its task with `tenant_id=''` and the tenant-scoped task
   API 404'd it (PAR-013). New `sutra.tenant` snapshot key carries the
   anchor on every suspended snapshot — rolling-upgrade safe because older
   readers ignore unknown `sutra.*` keys.

## Remaining gaps (not implied to be supported by the probes)

- Voting semantics （会签/或签/顺序签） beyond `completionCondition` — SF04-late.
  `completionCondition` itself is verified by PAR-015 (16/16 PASS) including the
  live `nrOf*` counters it reads.
- Dynamic add/remove sign (`createChangeActivityState`) — SF05.
- MI over CallActivity/SubProcess depth — mechanism shared, per-inner-kind
  verification pending; embedded-subprocess MI waits keep the SF02-R02
  explicit-failure posture.
- `loopDataOutputRef` / output collection — not modeled.
- Timer boundary per-iteration `timer_schedule` rows (ADR Q4) — not yet
  probed.
- Collection iteration (`loopDataInputRef`) is covered by PAR-014
  (19/19 PASS); `loopDataOutputRef` / output collection remains unmodeled.

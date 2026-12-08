# SF04 Probe Matrix — multi-instance scenarios (PAR-012 …)

Status: **specified, NOT RUN** — scenarios and SutraFlow package fixtures are
in place; live dual-engine execution is gated on ADR-SF04-01 implementation
(SF04-B). Flowable 8.0.0 semantics per `docs/SF04-MULTI-INSTANCE-ADR.md` §2.

Fixtures: `tests/flowable8-parity/sutra-packages/par012-mi-user-par`,
`par013-mi-user-seq` (SutraFlow `.sutra` sources). Flowable-side BPMN fixtures
and runner steps are added with the implementation PR — the SutraFlow side is
already deployable-shaped.

| Probe | Scenario | Flowable 8 expected | SutraFlow today | Status |
|---|---|---|---|---|
| PAR-012 | Parallel MI (`isSequential=false`, `loopCardinality=2`) over a `<q:task>` userTask | 2 concurrent runtime tasks under the MI activity; each independently claimable/completable; instance parks on both; completing one leaves the other OPEN; `nrOfInstances=2`, `nrOfActive`/`nrOfCompleted` track per completion | `sutra lint` → `SUTRA.CONFIG.BPMN.UNSUPPORTED_ELEMENT` (looped userTask, loader.rs:709) — verified 2026-12-09 | **BLOCKED → SF04-B** |
| PAR-013 | Sequential MI (`isSequential=true`, `loopCardinality=2`) over a `<q:task>` userTask | exactly 1 active task at a time; iteration 2's task appears only after iteration 1 completes; strict serial order | same lint-verified load rejection | **BLOCKED → SF04-B** |

## Acceptance assertions (to encode in the runner)

PAR-012 (parallel):
- after start: 2 `human_task` rows, same `task_definition_key`, **distinct**
  `activity_instance_id`, both OPEN; instance `waiting_event` holds 2 rows
  (requires the aii-keyed wait frontier — ADR-SF04-01 §4 option B).
- claim+complete task A → task B still OPEN, instance still parked;
  `nrOfCompleted=1`, `nrOfActive=1` observable in MI scope.
- complete task B → instance terminal; both tasks COMPLETED; history shows
  per-iteration activity instances.
- cancel mid-MI → both tasks CANCELLED in one commit (HT15 sweep extended to
  aii pairs).

PAR-013 (sequential):
- after start: exactly 1 OPEN task (iteration 0); no second task exists.
- complete it → iteration 1's task appears (new aii); complete → terminal.
- a late/duplicate complete on iteration 0's task id → 409, cannot touch
  iteration 1 (HT18 analogue per iteration).

## Dependencies

- ADR-SF04-01 implementation: aii-keyed `waiting_event` + snapshot frontier,
  MI runtime record, fan-out/join, `nrOf*` + element scoping, sequential
  `max_active=1`.
- Loader change: `reject_loop_characteristics` must stop rejecting
  `multiInstanceLoopCharacteristics` on `userTask` once the executor can
  park iterations — keep rejecting `standardLoopCharacteristics` on wait
  nodes until proven.
- Live run needs the parity stack (Flowable container + sutra dev stack);
  evidence lands in `tests/flowable8-parity/evidence/par-*.json`.

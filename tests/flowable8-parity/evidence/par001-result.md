# PAR-001 — dual-engine parity result

Scenario: start → userTask wait (`approve`/`AwaitDecision`) → complete → end.

## Flowable 8.0.0 (`flowable/flowable-rest:8.0.0`, H2, rest-admin:test)

- deploy `par001-approval.bpmn20.xml` → deploymentId `270250ec-…`, process def `par001-approval:1:…`
- start (businessKey `PAR001-F1`) → instance running, activityId null→task
- `GET /runtime/tasks` → 1 task, `taskDefinitionKey=approve`, name "Approve", priority 50
- `POST /runtime/tasks/{id} {"action":"complete"}` → 200
- runtime instance → 404; historic → `state=completed`, `endActivityId=end`, endTime set

Raw log: `par001-flowable8.log`

## SutraFlow (sutra-engine 0.9.0, PG16, approval-hold package dep-76103bce…)

- `POST /channels/approval-request {E2EId:PAR001-SUTRA-1}` → 200, instance `cb817cc1-…` parked (alias live, waiting_event row)
- `POST /channels/approval-decision {Decision:APPROVE}` → 200
- alias retired (`live=f`), `instance_state.terminal_at` set; audit_event rows written

## Normalized comparison

| Observation | Flowable 8 | SutraFlow | Match |
|---|---|---|---|
| deploy → definition | yes, versioned | yes, content-hash deploymentId | semantic match |
| start → instance active | yes | yes | match |
| wait point = userTask | ACT_RU_TASK row | waiting_event + alias | match (different mechanism) |
| complete → terminal | state=completed, runtime gone | terminal_at set, alias retired | match |
| history retained | ACT_HI_* | audit DB append-only | match |
| task entity fields (assignee etc.) | full | **absent** | KNOWN GAP (SF01-C, MISSING) |

Verdict: **PASS with recorded divergence** — lifecycle semantics match;
the Human Task entity gap is tracked as P0 in ENGINE-GAP-ANALYSIS.md, not
normalized away.

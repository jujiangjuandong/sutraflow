# SutraFlow Roadmap — SF02..SF12 (post-SF01)

Ordered by confirmed gaps (ENGINE-GAP-ANALYSIS.md). Each stage gates on real
tests + dual-engine parity scenarios, not source presence.

| Stage | Scope | Depends on |
|---|---|---|
| SF02 | BPMN core semantics hardening: token/scope edge cases, gateway join/deadlock matrix, local-variable scoping tests | — |
| SF03 | **Human Task Engine**: task store, identity-links, candidate resolution SPI, `/sutra/tasks` API, task-history in audit DB, todo/done queries | SF02 |
| SF04 | Multi-instance engine: counters, element vars, 会签/或签/顺序签, dynamic add/remove sign, sibling cancel, idempotent complete | SF03 (tasks are the MI unit of work) |
| SF05 | Dynamic process control: historic-node rollback, execution moves, withdraw/terminate, suspend/activate, cascade rules, migration atomicity | SF03+SF04 |
| SF06 | Async & events: signal/conditional events, compensation handlers, async before/after, job retry/backoff/DLQ, external-task depth | SF02 |
| SF07 | DMN/FEEL parity: TCK subset, hit-policy matrix, decision versioning, business-rule-task integration | — (parallel-safe) |
| SF08 | Enterprise reliability: outbox/inbox scenario matrix (PigX P16-R checklist), SSRF/DNS-pinning for outbound HTTP, tenant model, RLS audit | SF03 |
| SF09 | Access: Task/Job/History REST, OpenAPI completeness, Rust embedded SDK crate, ops console groundwork | SF03–SF06 |
| SF10 | Flowable 8 acceptance: full dual-engine matrix green | all above |
| SF11 | Platform integration: PigX-Rust adapter, Didaima adapter, third-party SDK consumers | SF10 |
| SF12 | Production certification: concurrency, soak, fault injection, rolling upgrade, backup/restore, resource benchmarks vs Flowable | SF10 |

## Parity harness growth

`tests/flowable8-parity/` starts with scenario `PAR-001` (see its README).
Every new engine capability lands with at least one numbered scenario;
scenarios are the acceptance currency for SF10.

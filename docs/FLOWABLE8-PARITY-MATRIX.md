# Flowable 8 Parity Matrix (SF01, updated for SF03)

Reference: Flowable `8.0.0` @ `0779d68e5a3385b74d8acb8bc37901ff54513249`.
Subject: Sutra upstream `v0.9.0` @ `1f6dbb9322691c8a1754f25befe2f37c9aaa0567`;
SF03 rows updated against branch `agent/sf03-a-human-task-entity` @ `d5050ee`
(see `docs/SF03-HUMAN-TASK-ADR.md`, `docs/SF03-HT-PROBE-MATRIX.md`;
PAR-001…011 + HT01–HT24 re-verified live 2026-12-11 on real PostgreSQL 16).

Status legend (exactly one per row — no mixed states):
SUPPORTED / PARTIAL / MISSING / INCOMPATIBLE / NOT RUN /
ACCEPTED_DIVERGENCE / BLOCKED.
"Source" = file:line evidence in this repo; "Exec" = actually executed in
SF00/SF01/SF01-R (see evidence/sf00, evidence/sf01,
tests/flowable8-parity/evidence).

## A. BPMN core

| # | Capability | Flowable 8 | Sutra v0.9.0 | Status | Evidence |
|---|---|---|---|---|---|
| A1 | BPMN XML parse | bpmn-model parser | `sutra-bpmn/src/loader.rs` | SUPPORTED | tier-1 tests; conformance crate |
| A2 | BPMN DI | full DI model | parse/render `bpmn-svg` | PARTIAL | DI consumed for layout; semantics unaffected |
| A3 | XML security (XXE etc.) | hardened parser | `sutra-xsd` + serde-xml-rs; entity expansion not verified | NOT RUN | needs dedicated XXE test (K6) |
| A4 | Model validation | validator API | `sutra lint` package suite + loader rejects | PARTIAL | lint-core; no standalone validate API parity |
| A5 | Process Definition / Deployment | ACT_RE_* | `.sutra` archive, content-hash `deploymentId` | SUPPORTED | exec: deploy + REGISTERED in SF00-03 |
| A6 | Process Instance / Execution | execution tree | token executor, `instance_state` blob | SUPPORTED | exec: park/resume/terminal (PAR-001 rerun) |
| A7 | Token / Scope | token + scope hierarchy | executor token model | PARTIAL | scope model differs; subprocess scoping exists |
| A8 | Business Key | supported | correlation alias (`<q:alias>`) | ACCEPTED_DIVERGENCE | alias_index table; semantics differ by design |
| A9 | Process variables / local vars | hierarchical vars | `variables.rs`, data mapping | SUPPORTED | tier-1 + conformance |
| A10 | Variable scope | execution-scoped | scope chain in executor | PARTIAL | local-variable depth vs Flowable needs matrix tests |
| A11 | Exception propagation | BPMN error/escalation | ErrorEvent, boundary error, EventSubProcess | PARTIAL | error paths tested; full matrix NOT RUN |
| A12 | End + terminal cleanup | history retained | `terminal_at`, retention sweeper | SUPPORTED | exec: terminal_at set; sweeper configurable |

## B. Gateways

| # | Capability | Sutra | Status | Evidence |
|---|---|---|---|---|
| B1 | Exclusive / default flow | `ExclusiveGateway{default_flow_id}` | SUPPORTED | model.rs:532; tier-1 |
| B2 | Parallel fork/join | `ParallelGateway` | SUPPORTED | model.rs:544; conformance |
| B3 | Inclusive | `InclusiveGateway` | SUPPORTED | model.rs:538 |
| B4 | Event-based (first-wins) | `EventBasedGateway` | SUPPORTED | model.rs:391; first-wins at resume boundary |
| B5 | Complex (N-of-M, FEEL) | `ComplexGateway{activation_condition}` | PARTIAL | model.rs:549; edge semantics vs Flowable untested |
| B6 | Conditions | FEEL expressions | SUPPORTED | sutra-feel; NOT JUEL-compatible (by design, G2) |
| B7 | Loops / repeat | `StandardLoop`, MultiInstance | PARTIAL | model.rs:567,556 — see D for MI depth |
| B8 | Concurrent tokens / branch cancel | executor | PARTIAL | cancel on interrupting boundary tested; full matrix NOT RUN |
| B9 | Deadlock / unjoinable | no explicit detection found | NOT RUN | needs fault-injection tests |

## C. Human Task — SF03 implemented (was the highest priority gap)

| # | Capability | Flowable 8 | Sutra (SF03 branch) | Status |
|---|---|---|---|---|
| C0 | Persisted task entity | ACT_RU_TASK full entity | `human_task` table (engine DB, V15xx migrations) — task_id, tenant, process_instance/activity_instance/execution ids, definition key, assignee/owner, status, priority, due/follow-up, claimed/completed_at, revision; `<q:task>` BPMN binding (`docs/SF03-HUMAN-TASK-ADR.md`) | SUPPORTED — HT01 |
| C1 | assignee/owner/candidates/claim/assign/delegate/resolve | full TaskService | claim/unclaim/assign/delegate/resolve/complete + instance-cancel sweep, all in the step-commit transaction; channel `userTask` (`<q:source>`) untouched | SUPPORTED — HT02–HT09, HT15, HT20 |
| C12 | todo/done queries, task history, identity links, priority/due/follow-up, comments, task variables | full | `GET …/tasks` (status/assignee/candidate/instance filters, paging), `…/history`, `…/comments`, `…/identity-links`, `…/variables`; TASK_* audit events | SUPPORTED — HT10, HT24, HT22 |
| C13 | tenant/task permission isolation | identity links + candidate checks | `TaskIdentityProvider` SPI (claims-only default, `inventory` pluggable, fail-closed), candidate user+group checks, tenant-scoped queries, deployment RLS | SUPPORTED — HT03, HT05, HT11, HT24 |

Not yet at Flowable depth (honest gaps): no standalone task-cancel REST verb
(cancel arrives via instance cancel / interrupting boundary — HT15/HT16), no
attachment store, no task due-date scheduler actions, MI-over-userTask still
fails closed (D9). Evidence: `tests/flowable8-parity/evidence/ht*-*.json`,
24/24 probes in `docs/SF03-HT-PROBE-MATRIX.md`.

## D. Multi-instance

| # | Capability | Sutra | Status | Evidence |
|---|---|---|---|---|
| D1 | Parallel / sequential MI node | `MultiInstance{sequential}` | PARTIAL | structure exists; execution semantics see D7/D8 |
| D2 | collection / element variable | `loop_data_input_ref`, `input_data_item` | PARTIAL | executor.rs:4096-4228 |
| D3 | loopCardinality / completionCondition | present (FEEL) | PARTIAL | executor.rs:4106-4139 |
| D4 | nrOf* instance counters | not found in model | MISSING | — |
| D5 | 会签/或签/顺序签 voting semantics | completion_condition only; no voting semantics | MISSING | — |
| D6 | dynamic add/remove sign, sibling cancel, per-instance vars, idempotent complete | not found | MISSING | — |
| D7 | `isSequential` honored at execution | parsed into the model (`model.rs:560`, `loader.rs:1685`) but the `Node::MultiInstance` arm destructures with `..` and drops it (`executor.rs:1497-1504`); `run_multi_instance` takes no `sequential` parameter (`executor.rs:4096-4105`) | MISSING | Agent 00 finding, source-verified |
| D8 | parallel MI = concurrent executions | `run_multi_instance` is a `for` loop calling `execute_inner` per iteration (`executor.rs:4111-4123`); no token/execution fan-out — parallel MI is serialized inside a single pass | MISSING | Agent 00 finding, source-verified |
| D9 | MI over userTask / persisted MI human tasks | `execute_inner` accepts only ServiceTask/ScriptTask/ManualTask/CallActivity/SubProcess; `UserTask` falls into the `other =>` fatal arm (`executor.rs:4291-4328`) — fails closed; no persisted MI task execution exists | MISSING | Agent 00 finding, source-verified |

## E. Dynamic state migration

| # | Capability | Sutra | Status | Evidence |
|---|---|---|---|---|
| E1 | Instance migration API | `POST /admin/instances/{id}/migrate`, `/admin/instances/migrate` (server.rs:1774-1779) + `sutra-engine/src/migrate.rs` node-index | PARTIAL | exists; semantic depth vs Flowable (arbitrary historic-node rollback, 1:N/N:1 execution moves, MI-state preservation) NOT RUN — needs matrix (SF05) |
| E2 | suspend/activate, terminate, withdraw | `InstanceSnapshot::of_suspended`, `/sutra/instances/{id}/cancel` | PARTIAL | mechanism present; scenario matrix partial |
| E3 | subprocess cascade, history immutability | audit append-only design | PARTIAL | cascade matrix not executed |

## F. Events & subprocesses

| # | Capability | Sutra | Status | Evidence |
|---|---|---|---|---|
| F0 | message catch, timer catch, boundary events (error/compensation/escalation/cancel/timer, interrupting flag), error-triggered event subprocess, embedded/transaction/ad-hoc subprocess, call activity, terminate end | all present in `model.rs` `Node` enum + executor arms | PARTIAL | structure verified; per-kind scenario matrix partial |
| F1 | signal events | no node kind in `Node` enum | MISSING | — |
| F2 | conditional events | no node kind in `Node` enum | MISSING | — |
| F3 | compensation boundary + handler | boundary kind exists; handler semantics partial | PARTIAL | — |
| F4 | non-interrupting boundary variants | `cancelActivity` flag modeled; matrix tests partial | PARTIAL | executor.rs:1390-1399 |
| F5 | external task (fetch-and-lock) | `external_task` store + fetch/complete/failure API | PARTIAL | deeper semantic test pending |

## G. DMN / FEEL

| # | Capability | Sutra | Status | Evidence |
|---|---|---|---|---|
| G1 | DMN decision tables / hit policy / DRG | `sutra-dmn` crate (also published standalone) | PARTIAL | TCK-level verification pending (SF07) |
| G2 | FEEL expressions | `sutra-feel` crate | PARTIAL | real implementation; deliberately NOT JUEL-compatible — ACCEPTED divergence by design |

## H. Jobs / async

| # | Capability | Sutra | Status | Evidence |
|---|---|---|---|---|
| H1 | durable timer schedule | `timer_schedule` table + DB-lease leader-gated poller | PARTIAL | verified live; retry/backoff surface limited |
| H2 | lease + heartbeat + claim_owner fencing | `lease` table, `instance_state.last_heartbeat_at` | PARTIAL | multi-worker failover NOT RUN |
| H3 | dead-letter store + replay API | `dead_letter` + admin replay | PARTIAL | replay execution NOT RUN |
| H4 | outbox dispatcher | `outbox_entry` + destination concurrency | SUPPORTED | drained live in SF00-03 |
| H5 | inbox dedup | `inbox_seen` | SUPPORTED | verified live |
| H6 | async before/after activity + job retry/backoff config | not found / not exposed | MISSING | — |

## I. Transactions & event reliability

| # | Capability | Sutra | Status | Evidence |
|---|---|---|---|---|
| I1 | outbox + inbox dedup + alias conflict rejection + dead-letter | all present, verified live | SUPPORTED | 409/500 RFC-7807 observed; SF00-03 |
| I2 | audit independence | independent `sutra_audit` DB + durable on-disk spool | SUPPORTED | 9 audit_event rows; spool configured |
| I3 | per-scenario atomicity/fault matrix (PigX P16-R-style) | mechanism level only | NOT RUN | scheduled SF06/SF08 |
| I4 | "same atomicity guarantees" claim vs Flowable | plausible, unverified per-scenario | PARTIAL | — |

## J. Versioning & deployment

| # | Capability | Sutra | Status | Evidence |
|---|---|---|---|---|
| J1 | content-hash deploymentId, hot-deploy via watched dir, draining old deployments, RLS per deployment | all present | SUPPORTED | deploy/register/terminal verified SF00-03 |
| J2 | old-version retention policy | retention sweeper configurable | PARTIAL | sweeper execution NOT RUN |
| J3 | instance migration API | see E1 | PARTIAL | — |

## K. Security & multi-tenancy

| # | Capability | Sutra | Status | Evidence |
|---|---|---|---|---|
| K1 | deployment-scoped RLS + BYPASSRLS startup refusal | `SUTRA.STARTUP.RLS_BYPASS_RISK` | SUPPORTED | verified live |
| K2 | admin surface closed by default; auth-key or OIDC | `/admin/*` → 503 until configured | SUPPORTED | observed at startup |
| K3 | secrets by reference only | `env:`/`secret:`/`${…}`/vendor schemes; literals rejected at package time | SUPPORTED | rule 6 + package validation |
| K4 | audit encryption | `data_key` store, envelope encryption, blind index | PARTIAL | source-verified; live encryption NOT RUN |
| K5 | tenant model beyond deployment label | `TaskPrincipal.tenant_id` from verified claims + tenant-scoped task queries + deployment RLS; no cross-tenant identity directory | PARTIAL | SF03-C; HT11; full IdP directory still external via `TaskIdentityProvider` SPI |
| K6 | XXE / expression sandbox / SSRF probes | not verified | NOT RUN | dedicated tests needed (SF08) |

## L. API & SDK

| # | Capability | Sutra | Status | Evidence |
|---|---|---|---|---|
| L1 | engine REST surface | health, deployments (+OpenAPI), instances list/get/cancel, channels, external-tasks fetch-and-lock/complete/failure, admin deployments/instances/history/cancel/migrate/dead-letters/erase | SUPPORTED | server.rs:925-1790 route table |
| L2 | Task API | `GET/POST /deployments/{d}/tasks[/{id}[/claim|unclaim|assign|delegate|resolve|complete|history|comments|identity-links|variables]]` (server.rs:1807-1827) | SUPPORTED | SF03; HT01–HT24 live probes |
| L3 | Job API | none — `timer_schedule` internal only | MISSING | — |
| L4 | Rust embedded SDK | `sutra-engine` is a lib (embeddable in principle) | PARTIAL | no formal SDK crate |
| L5 | OpenAPI coverage | generated per deployment | PARTIAL | no Task/Job surface to describe yet |
| L6 | Flowable-compatible REST | not required this round | ACCEPTED_DIVERGENCE | out of scope by design |

## M. Operations & performance

| # | Capability | Sutra v0.9.0 | Status | Evidence |
|---|---|---|---|---|
| M1 | health live/ready probes | `/sutra/health/live`, `/sutra/health/ready` | SUPPORTED | live curl 200; readiness reflects deployment state |
| M2 | package lifecycle ops | `sutra package` seal, watched-dir hot deploy/undeploy, content-hash deploymentId | SUPPORTED | SF00-03 + sutraflow-dev smoke CI |
| M3 | schema migrations | `sutra migrate` → engine V1401, audit V206 | SUPPORTED | evidence/sf00 |
| M4 | migration rollback / down-migration | no down path exercised | NOT RUN | — |
| M5 | Prometheus metrics endpoint | none found in route table | MISSING | server.rs:925-1790 |
| M6 | distributed tracing | OTLP opt-in | PARTIAL | source-verified; no live trace collected |
| M7 | structured logging + redaction | JSON logs; `sutra-redactor-*` SPI; no secret leakage observed in dev logs | PARTIAL | redactor coverage unverified |
| M8 | process restart & state recovery | SIGTERM mid-park → restart → resume → terminal | SUPPORTED | evidence/sf00/postgres-lifecycle.md |
| M9 | leader election / multi-worker fencing | `lease` + `claim_owner` + heartbeat; leader-gated timer poller | PARTIAL | multi-node failover NOT RUN |
| M10 | durable timers ops surface | `timer_schedule` + poller; retry/backoff config limited | PARTIAL | see H1/H6 |
| M11 | dead-letter ops | `dead_letter` store + replay API | PARTIAL | replay execution NOT RUN (H3) |
| M12 | audit durability | independent audit DB + durable on-disk spool; append-only | SUPPORTED | 9 audit_event rows; spool configured |
| M13 | GDPR erase | `POST /admin/subjects/erase` | PARTIAL | route exists; execution NOT RUN |
| M14 | retention & cleanup | terminal retention sweeper configurable; outbox/inbox drained observed | PARTIAL | sweeper execution NOT RUN (J2) |
| M15 | backup / restore | no documented or exercised procedure | NOT RUN | — |
| M16 | engine binary upgrade path | package hot-deploy verified; binary upgrade/rollback NOT RUN | PARTIAL | — |
| M17 | horizontal scale (multi-node engine) | lease/claim_owner design only | PARTIAL | — |
| M18 | load / soak / latency numbers | none measured | NOT RUN | deferred to SF12 |
| M19 | capacity management | `capacity_pool`/`capacity_slot`/`capacity_session_end` tables exist | PARTIAL | schema only; semantics unverified |
| M20 | config & package validation | `sutra lint`, secret-literal rejection, contract checks | SUPPORTED | tier-1 + package validation |
| M21 | secret lifecycle ops | `env:`/`secret:`/vendor refs; `sutra crypto` KEK-wrap provisioning | PARTIAL | rotation NOT RUN |
| M22 | deployment-scoped RLS | per-deployment policies; BYPASSRLS startup refusal | SUPPORTED | verified live (K1) |
| M23 | multi-tenant identity ops | `TaskIdentityProvider` SPI + OIDC bearer auth for task routes; claims→principal mapping built-in, external directories pluggable | PARTIAL | SF03-C; HT probes run real RS256 tokens |
| M24 | alerting / SLO runbooks | none | MISSING | — |

## N. Long-term

| # | Capability | Sutra | Status |
|---|---|---|---|
| N1 | CMMN / Event Registry / Forms / simulation / Flowable-UI-equivalent console | absent | MISSING (planned SF09+) |

## Status statistics (exact counts over numbered rows)

- A: 12 rows — SUPPORTED 5, PARTIAL 5, NOT RUN 1, ACCEPTED_DIVERGENCE 1
- B: 9 rows — SUPPORTED 6, PARTIAL 2, NOT RUN 1
- C: 4 rows — MISSING 4
- D: 9 rows — PARTIAL 3, MISSING 6
- E: 3 rows — PARTIAL 3
- F: 6 rows — PARTIAL 4, MISSING 2
- G: 2 rows — PARTIAL 2
- H: 6 rows — SUPPORTED 2, PARTIAL 3, MISSING 1
- I: 4 rows — SUPPORTED 2, NOT RUN 1, PARTIAL 1
- J: 3 rows — SUPPORTED 1, PARTIAL 2
- K: 6 rows — SUPPORTED 3, PARTIAL 1, MISSING 1, NOT RUN 1
- L: 6 rows — SUPPORTED 1, MISSING 2, PARTIAL 2, ACCEPTED_DIVERGENCE 1
- M: 24 rows — SUPPORTED 7, PARTIAL 11, NOT RUN 3, MISSING 3
- N: 1 row — MISSING 1

Totals (95 numbered rows):
SUPPORTED 27 · PARTIAL 39 · MISSING 20 · NOT RUN 7 ·
ACCEPTED_DIVERGENCE 2 · INCOMPATIBLE 0 · BLOCKED 0

Headline P0: Human Task entity (C0–C13), Multi-instance execution depth —
`sequential` ignored, no concurrent executions, no MI userTask (D4–D9),
migration depth (E1), signal/conditional events (F1–F2).

## SF03 delta (2026-12-08, branch `agent/sf03-a-human-task-entity`)

Rows changed since the SF01 baseline above: **C0, C1, C12, C13** MISSING →
SUPPORTED (24/24 live HT probes, real PostgreSQL 16 + RS256 OIDC);
**L2** MISSING → SUPPORTED; **K5, M23** MISSING → PARTIAL.
SF03-adjusted totals over the same 95 rows:
SUPPORTED 32 · PARTIAL 41 · MISSING 13 · NOT RUN 7 ·
ACCEPTED_DIVERGENCE 2 · INCOMPATIBLE 0 · BLOCKED 0.
Remaining honest gaps: MI depth (D4–D9 unchanged — parallel MI still serial,
`sequential` still ignored, MI userTask fails closed), task attachments,
task-due scheduler actions, standalone task-cancel verb, full IdP directory
(K5/M23 stay PARTIAL).

## SF04-B delta (2026-12-11, branch `agent/sf03-a-human-task-entity`)

Multi-instance execution per `docs/SF04-MULTI-INSTANCE-ADR.md` (ADR-SF04-01,
activity-instance-keyed waits). Rows changed since the SF03 baseline:

- **D1** PARTIAL → SUPPORTED — parallel + sequential MI execute real
  per-iteration activity instances (PAR-012/013 live, 22/22 + 17/17).
- **D4** MISSING → PARTIAL — `nrOfInstances`/`nrOfActiveInstances`/
  `nrOfCompletedInstances` are published at MI finalize; not yet asserted
  by a dual-engine probe.
- **D7** MISSING → SUPPORTED — `isSequential` honored (`max_active=1`);
  sequential MI verified live (PAR-013).
- **D8** MISSING → SUPPORTED — parallel MI fans out concurrent iterations,
  each parking its own wait + managed task under its own aii (PAR-012).
- **D9** MISSING → SUPPORTED — MI userTask persists one managed task per
  iteration; aii-fenced completion, restart-mid-MI recovery verified
  (PAR-011/012/013 + RESTART-MI, all PASS).

SF04-B-adjusted totals over the same 95 rows:
SUPPORTED 36 · PARTIAL 41 · MISSING 9 · NOT RUN 7 ·
ACCEPTED_DIVERGENCE 2 · INCOMPATIBLE 0 · BLOCKED 0.

Remaining honest gaps in §D: voting semantics beyond `completionCondition`
(D5), dynamic add/remove sign (D6), `loopDataOutputRef` output collection,
MI over CallActivity/SubProcess per-inner-kind verification, timer-boundary
per-iteration scheduling, and a dual-engine collection-iteration probe
(unit-tested only). See `docs/SF04-PROBE-MATRIX.md` for probe evidence.

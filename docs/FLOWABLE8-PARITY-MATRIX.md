# Flowable 8 Parity Matrix (SF01)

Reference: Flowable `8.0.0` @ `0779d68e5a3385b74d8acb8bc37901ff54513249`.
Subject: Sutra upstream `v0.9.0` @ `1f6dbb9322691c8a1754f25befe2f37c9aaa0567`.

Status legend: SUPPORTED / PARTIAL / MISSING / INCOMPATIBLE / NOT RUN /
BLOCKED / ACCEPTED_DIVERGENCE. "Source" = file:line evidence in this repo;
"Exec" = actually executed in SF00/SF01 (see evidence/sf00, evidence/sf01).

## A. BPMN core

| # | Capability | Flowable 8 | Sutra v0.9.0 | Status | Evidence |
|---|---|---|---|---|---|
| A1 | BPMN XML parse | bpmn-model parser | `sutra-bpmn/src/loader.rs` | SUPPORTED | tier-1 tests; conformance crate |
| A2 | BPMN DI | full DI model | parse/render `bpmn-svg` | PARTIAL | DI consumed for layout; semantics unaffected |
| A3 | XML security (XXE etc.) | hardened parser | `sutra-xsd` + serde-xml-rs; entity expansion not verified | NOT RUN | needs dedicated XXE test |
| A4 | Model validation | validator API | `sutra lint` package suite + loader rejects | PARTIAL | lint-core; no standalone validate API parity |
| A5 | Process Definition / Deployment | ACT_RE_* | `.sutra` archive, content-hash `deploymentId` | SUPPORTED | exec: deploy + REGISTERED in SF00-03 |
| A6 | Process Instance / Execution | execution tree | token executor, `instance_state` blob | SUPPORTED | exec: park/resume/terminal |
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
| B6 | Conditions | FEEL expressions | SUPPORTED | sutra-feel; NOT JUEL-compatible (by design) |
| B7 | Loops / repeat | `StandardLoop`, MultiInstance | SUPPORTED | model.rs:567,556 |
| B8 | Concurrent tokens / branch cancel | executor | PARTIAL | cancel on interrupting boundary tested; full matrix NOT RUN |
| B9 | Deadlock / unjoinable | no explicit detection found | NOT RUN | needs fault-injection tests |

## C. Human Task — highest priority gap

| # | Capability | Flowable 8 | Sutra v0.9.0 | Status |
|---|---|---|---|---|
| C0 | Persisted task entity | ACT_RU_TASK full entity | **none** — `UserTask` is a channel wait-state (`model.rs:484`: id/name/channels only); no task table in `sutra-persistence/src/stores/` | **MISSING** |
| C1 | assignee/owner/candidates/claim/assign/delegate/resolve/transfer | full TaskService | absent | MISSING |
| C12 | todo/done queries, task history, identity links, priority/due/follow-up, comments, attachments | full | absent | MISSING |
| C13 | tenant/task permission isolation | identity links + candidate checks | absent (deployment-RLS only) | MISSING |

Conclusion: upstream userTask = "park until a message arrives on a bound
channel". A real Human Task engine must be **added** (new store + API +
executor integration) — it does not require rewriting the executor; see
ENGINE-GAP-ANALYSIS §C and ROADMAP SF03.

## D. Multi-instance

| # | Capability | Sutra | Status |
|---|---|---|---|
| D1 | Parallel / sequential MI | `MultiInstance{sequential}` | PARTIAL — structure exists |
| D2 | collection / element variable | `loop_data_input_ref`, `input_data_item` | PARTIAL |
| D3 | loopCardinality / completionCondition | present (FEEL) | PARTIAL |
| D4 | nrOf* instance counters | not found in model | MISSING |
| D5 | 会签/或签/顺序签 semantics | completion_condition only; no voting semantics | MISSING/PARTIAL |
| D6 | dynamic add/remove sign, sibling cancel, per-instance vars, idempotent complete | not found | MISSING |

## E. Dynamic state migration

| # | Capability | Sutra | Status |
|---|---|---|---|
| E1 | Instance migration API | `POST /admin/instances/{id}/migrate`, `/admin/instances/migrate` (server.rs:1774-1779) + `sutra-engine/src/migrate.rs` node-index | PARTIAL — exists; semantic depth vs Flowable (arbitrary historic-node rollback, 1:N/N:1 execution moves, MI-state preservation) NOT RUN/needs matrix |
| E2 | suspend/activate, terminate, withdraw | `InstanceSnapshot::of_suspended`, `/sutra/instances/{id}/cancel` | PARTIAL |
| E3 | subprocess cascade, history immutability | audit append-only design | PARTIAL/NOT RUN |

## F. Events & subprocesses

Message catch, timer catch, boundary (error/compensation/escalation/cancel/
timer, interrupting flag), event subprocess (error-triggered), embedded/
transaction/ad-hoc subprocess, call activity, terminate end — all present in
`model.rs`. Signal events: **not found** in Node enum → MISSING. Conditional
events: not found → MISSING. Compensation boundary kind exists; compensation
handler semantics PARTIAL. External Task: `external_task` store + fetch-and-lock
API exists → PARTIAL/SUPPORTED pending deeper test.

## G. DMN / FEEL

`sutra-dmn` + `sutra-feel` are real crates (also published standalone).
Decision tables, hit policy, DRG — PARTIAL pending TCK-level verification.
FEEL is a Rust implementation — deliberately NOT JUEL-compatible
(ACCEPTED_DIVERGENCE; security benefit: no JVM expression escape).

## H. Jobs / async

`timer_schedule` durable table, DB-lease leader-gated timer poller,
`lease` table with heartbeat (`instance_state.last_heartbeat_at`),
`dead_letter` + replay API, outbox dispatcher with destination concurrency.
Async before/after activity semantics, job retry/backoff config surface —
PARTIAL; multi-worker fencing via claim_owner — PARTIAL.

## I. Transactions & event reliability

Outbox (`outbox_entry`), inbox dedup (`inbox_seen`), durable audit spool +
independent audit DB, dead-letter replay, alias conflict rejection — all
verified live in SF00-03. Same atomicity guarantees as PigX P16-R整改 need
per-scenario verification → mostly SUPPORTED at mechanism level; scenario
matrix PARTIAL.

## J. Versioning & deployment

Content-hash deploymentId, hot-deploy via watched dir, draining old
deployments, instance migration API, RLS per deployment — SUPPORTED
(deploy/register/terminal verified). Old-version retention policy configurable
(retention sweeper). Re-start version persistence verified in SF00-03.

## K. Security & multi-tenancy

Deployment-scoped RLS, BYPASSRLS startup refusal, admin auth (key or OIDC),
secrets-by-reference (`env:`/`secret:`/`vault:` — literals rejected at
package time), audit encryption keys (`data_key`, envelope encryption),
GDPR erase endpoint. XXE/expression-sandbox/SSRF specifics → NOT RUN items.
Tenant = deployment package label today; true multi-tenant identity model is
a gap → PARTIAL.

## L. API & SDK

REST: health, deployments (+OpenAPI per deployment), instances
(list/get/cancel), channels, external-tasks fetch-and-lock/complete/failure,
admin deployments/instances/history/cancel/migrate/dead-letters/erase.
No Task API (no tasks), no dedicated Job API, no Rust embedded SDK crate yet
(engine is a lib `sutra-engine` — embeddable in principle). OpenAPI generated
per deployment. Flowable-compat REST: not required this round.

## N. Long-term

CMMN / Event Registry / Forms / simulation / Flowable-UI-equivalent console:
absent → MISSING (planned SF09+).

## Status statistics (SF01 snapshot)

- SUPPORTED: ~14 · PARTIAL: ~22 · MISSING: ~15 · NOT RUN: ~8 ·
  ACCEPTED_DIVERGENCE: ~2 · INCOMPATIBLE: 0 confirmed · BLOCKED: 0
- Headline P0: Human Task entity (C0–C13), Multi-instance voting/dynamic
  semantics (D4–D6), migration depth (E1), signal/conditional events (F).

# SutraFlow — Architecture (SF00 snapshot)

Scope: what exists in upstream Sutra v0.9.0 as inherited by SutraFlow.
Deeper rationale lives in `docs/src/` (upstream mdBook) and `CLAUDE.md`.

## Process view

```
channel (HTTP / AMQP / Kafka / SQS / RabbitMQ / file / GCP-PubSub / Dapr /
Knative / LLM-transport …)
   │  typed, schema-validated intake
   ▼
.sutra deployment archive ──► sutra-engine (single binary, Rust)
   │                            ├─ sutra-bpmn   BPMN 2.0 + q: model/loader
   │                            ├─ sutra-executor token executor
   │                            ├─ sutra-feel / sutra-dmn / sutra-srl /
   │                            │   sutra-templates   expression & decisions
   │                            ├─ sutra-persistence  durable state (PG/MySQL/…)
   │                            ├─ sutra-channels     protocol-neutral dispatch
   │                            └─ sutra-transport-*  concrete brokers/HTTP
   ▼
PostgreSQL 16 (engine state)   +   PostgreSQL (audit DB) + durable audit spool
```

## Load-bearing properties (verified in source)

- **Message-native**: a start event binds a channel + message type; payloads
  are decoded and schema-validated at intake; violations are routable.
- **Token executor**: `sutra-executor` walks BPMN nodes; wait states park
  durable `waiting_event` rows and resume via channel correlation
  (`alias_index`, `subject_index`).
- **Content-addressed deploys**: `deploymentId` = archive content hash;
  dropping a `.sutra` into `SUTRA_DEPLOYMENTS_DIR` hot-deploys; in-flight
  instances keep their version (version isolation, see SF01-J).
- **Durable everything**: `instance_state`, `outbox_entry`, `inbox_seen`,
  `timer_schedule`, `lease`, `dead_letter`, `external_task`,
  `capacity_pool/slot`, `channel_instance`, `data_key` (envelope encryption).
- **DB-leader gated background work**: timer poller, stuck-instance sweeper,
  retention sweeper all run under `sutra_transport_spi::leadership` DB leases
  → safe multi-replica.
- **RLS tenant isolation**: per-`deployment_id` row-level-security policies
  on engine tables; engine refuses BYPASSRLS roles.
- **Audit**: independent audit DB + on-disk durable spool with shipper;
  GDPR subject erasure endpoint (`/admin/subjects/erase`).
- **Admin surface**: `/admin/*` closed (503) until auth-key or OIDC is
  configured; covers deployments, instances, history, cancel, migrate,
  dead-letter replay, subject erase.

## Node coverage (sutra-bpmn `model.rs::Node`)

Start/End/TerminateEnd, ErrorEvent, IntermediateThrow, LinkCatch,
MessageCatch, EventBasedGateway, ReceiveTask, TimerCatch, BoundaryEvent
(error/compensation/escalation/cancel/timer), ServiceTask, DataTask,
ScriptTask, ManualTask, SendTask, BusinessRuleTask, **UserTask (wait-state
only — see gap SF01-C)**, CallActivity, SubProcess, TransactionSubProcess,
AdHocSubProcess, EventSubProcess, CancelEndEvent, all five gateway kinds,
MultiInstance (sequential/cardinality/collection/completion-condition),
StandardLoop.

## What SutraFlow adds on top (planned, per ROADMAP)

Nothing yet beyond scaffolding — SF02+ fills confirmed gaps (Human Task
engine first). Java Flowable remains a parity reference only; no JVM in
production.

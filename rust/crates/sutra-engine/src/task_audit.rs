//! `TASK_*` audit events — the reliable projection of `human_task` transitions
//! (SF03-E, `docs/SF03-HUMAN-TASK-ADR.md` §6).
//!
//! The `human_task` row is the authoritative task state; these events are its audit
//! projection into the independent audit store via the durable spool — the same path
//! every other audit event takes (append → spool sync → shipper → `audit_event`). They
//! are emitted ONLY for mutations that already committed: the seqs come from
//! `human_task_event_seq` (V1502), which allocates from [`TASK_EVENT_SEQ_BASE`] upward —
//! a band the executor's per-instance counter can never reach, so task events can never
//! collide with executor events under the `(deployment_id, instance_id, seq)` dedup key.
//!
//! Sink: `"sql"`, like every engine-written event (migration, erasure) — the audit
//! database IS the reliable projection SF03-E requires. A deployment with no audit
//! spool wired emits nothing (there is nowhere reliable to project to).

use serde_json::{json, Value};
use sqlx::PgPool;
use sutra_channels::{AuditEvent, AuditSpoolSender};
use sutra_persistence::stores::{HumanTaskRow, PgHumanTaskStore};
use sutra_persistence::{DeploymentId as PersistDeploymentId, Result as PersistResult};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;
use uuid::Uuid;

/// One committed task mutation to project. `task` is the POST-write row; `from_status`
/// is the pre-write status when the emitter knows it (API transitions, step `Complete`),
/// `None` for creations.
pub(crate) struct TaskAuditEntry {
    pub event_type: &'static str,
    pub task: HumanTaskRow,
    pub from_status: Option<String>,
    /// The acting principal. For step-driven writes this is the `Complete`/`Cancel` op's
    /// recorded actor; `None` for system-side creations and sweeps.
    pub actor: Option<String>,
    /// Extra payload members merged into `payload_json` (e.g. `reason`, `op`).
    pub detail: Value,
}

impl TaskAuditEntry {
    /// A creation event for a task row that just committed.
    pub fn created(task: HumanTaskRow) -> Self {
        Self {
            event_type: "TASK_CREATED",
            task,
            from_status: None,
            actor: None,
            detail: json!({ "op": "create" }),
        }
    }

    /// A guarded transition (`Claim`/`Assign`/`Delegate`/`Resolve`/`Complete`/`Cancel`/
    /// `Unclaim`) that just committed. `event_type` is the caller's mapping of the op —
    /// the store deliberately does not name audit vocabulary.
    pub fn transitioned(
        event_type: &'static str,
        transition: &sutra_persistence::stores::TaskTransition,
        actor: Option<String>,
        detail: Value,
    ) -> Self {
        Self {
            event_type,
            task: transition.task.clone(),
            from_status: Some(transition.from_status.clone()),
            actor: actor.or_else(|| transition.actor.clone()),
            detail,
        }
    }
}

/// The per-task monotonic event id / idempotency key (ADR §6): `<task_id>:<version>` —
/// the post-write `version` equals the `human_task_history` seq the same commit wrote,
/// so the projection's ordering matches the durable log's.
fn event_id(task: &HumanTaskRow) -> String {
    format!("{}:{}", task.task_id, task.version)
}

/// Project `entries` into `TASK_*` audit events on `instance_id`'s journal and append
/// them to the spool. Call ONLY after the mutations they describe have committed —
/// seqs are allocated post-commit so a rolled-back step never burns journal numbers
/// for events that do not exist. Returns `Err` when seq allocation fails; a spool
/// barrier failure is logged, not fatal — the spool itself is durable and the shipper
/// recovers (HT22), so the committed task state is never reported as failed over its
/// projection.
pub(crate) async fn emit_task_audit(
    pool: &PgPool,
    spool: Option<&AuditSpoolSender>,
    deployment: &PersistDeploymentId,
    instance_id: Uuid,
    entries: Vec<TaskAuditEntry>,
) -> PersistResult<()> {
    let Some(spool) = spool else {
        return Ok(());
    };
    if entries.is_empty() {
        return Ok(());
    }
    let seqs = PgHumanTaskStore::new(pool.clone())
        .allocate_task_event_seqs(deployment, instance_id, entries.len())
        .await?;
    debug_assert_eq!(seqs.len(), entries.len());
    let now = OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_else(|_| "".to_string());
    for (entry, seq) in entries.into_iter().zip(seqs) {
        let id = event_id(&entry.task);
        let mut payload = json!({
            "taskId": entry.task.task_id,
            "eventId": id,
            "idempotencyKey": id,
            "taskVersion": entry.task.version,
            "fromStatus": entry.from_status,
            "toStatus": entry.task.status,
            "actor": entry.actor,
            "nodeId": entry.task.node_id,
            "activityInstanceId": entry.task.activity_instance_id,
            "assignee": entry.task.assignee,
            "owner": entry.task.owner,
        });
        if let (Some(base), Some(extra)) = (payload.as_object_mut(), entry.detail.as_object()) {
            for (k, v) in extra {
                base.insert(k.clone(), v.clone());
            }
        }
        spool.append(AuditEvent {
            sink: "sql".to_string(),
            deployment_id: deployment.as_str().to_string(),
            tenant: entry.task.tenant_id.clone(),
            instance_id: entry.task.instance_id.to_string(),
            seq: u32::try_from(seq).unwrap_or(u32::MAX),
            at: now.clone(),
            event_type: entry.event_type.to_string(),
            node_id: Some(entry.task.node_id.clone()),
            activity_instance_id: Some(entry.task.activity_instance_id.clone()),
            diagnostic_code: None,
            diagnostic_json: None,
            payload_json: payload.to_string(),
            correlation: Default::default(),
            attempt: None,
        });
    }
    if let Err(e) = spool.barrier().await {
        tracing::warn!(
            instance_id = %instance_id,
            deployment = deployment.as_str(),
            error = %e,
            "TASK_* audit events appended but the spool sync failed; the shipper recovers \
             from the durable spool (HT22)"
        );
    }
    Ok(())
}

/// The `StepTaskOutcome` → audit entries for a committed step: `TASK_CREATED` per
/// created row (rows re-read post-commit so the payload is the committed state) and
/// one event per applied transition, typed by the post-write status (a step's task
/// writes only ever produce `COMPLETED` or `CANCELLED`).
pub(crate) async fn step_outcome_entries(
    pool: &PgPool,
    deployment: &PersistDeploymentId,
    outcome: &sutra_persistence::step::StepTaskOutcome,
) -> PersistResult<Vec<TaskAuditEntry>> {
    let store = PgHumanTaskStore::new(pool.clone());
    let mut entries = Vec::with_capacity(outcome.created.len() + outcome.transitions.len());
    for task_id in &outcome.created {
        if let Some(task) = store.get(deployment, *task_id).await? {
            entries.push(TaskAuditEntry::created(task));
        }
    }
    for t in &outcome.transitions {
        entries.push(transition_entry(t));
    }
    Ok(entries)
}

/// One committed [`TaskTransition`] → its `TASK_*` entry, typed by the post-write
/// status. Step writes only ever produce `COMPLETED` or `CANCELLED`; the API path
/// names its own type per op instead.
pub(crate) fn transition_entry(t: &sutra_persistence::stores::TaskTransition) -> TaskAuditEntry {
    let event_type = match t.task.status.as_str() {
        sutra_persistence::stores::TASK_COMPLETED => "TASK_COMPLETED",
        sutra_persistence::stores::TASK_CANCELLED => "TASK_CANCELLED",
        _ => "TASK_ASSIGNED",
    };
    let detail = match t.task.cancel_reason.clone() {
        Some(reason) => json!({ "reason": reason }),
        None => json!({}),
    };
    TaskAuditEntry::transitioned(event_type, t, None, detail)
}

/// Emit for a step outcome, logging (never failing) projection errors: the step
/// already committed — its task state is authoritative and must not be reported as
/// failed because its audit projection hit a store error.
pub(crate) async fn emit_step_task_audit(
    bridge_pool: &PgPool,
    spool: Option<&AuditSpoolSender>,
    deployment: &PersistDeploymentId,
    instance: Uuid,
    outcome: &sutra_persistence::step::StepTaskOutcome,
) {
    match step_outcome_entries(bridge_pool, deployment, outcome).await {
        Ok(entries) => {
            if let Err(e) = emit_task_audit(bridge_pool, spool, deployment, instance, entries).await
            {
                tracing::warn!(
                    instance_id = %instance,
                    deployment = deployment.as_str(),
                    error = %e,
                    "TASK_* audit projection failed after a committed step; task state is \
                     authoritative and unaffected"
                );
            }
        }
        Err(e) => {
            tracing::warn!(
                instance_id = %instance,
                deployment = deployment.as_str(),
                error = %e,
                "TASK_* audit projection could not read committed task rows"
            );
        }
    }
}

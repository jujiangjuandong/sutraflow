//! Human-task store (`human_task`, V1501) — the authoritative managed-task state (SF03-A,
//! `docs/SF03-HUMAN-TASK-ADR.md`).
//!
//! Semantics: one row per managed `userTask` activation, written in the SAME step commit that
//! parks the instance's token — task creation is atomic with activity entry, task completion is
//! atomic with flow resume, and instance-terminal commits cancel every still-open task of the
//! instance. The audit database's `TASK_*` events are the reliable projection; THIS table is
//! the record an operator and the task API actually read.
//!
//! Identity: `(deployment_id, instance_id, activity_instance_id)` is unique — a re-entered node
//! mints a new activity id (SF02-02) and therefore a NEW task; a late request naming the old
//! activity can never complete the new one (HT17/HT18).
//!
//! Concurrency: every mutation is a single guarded `UPDATE … WHERE task_id AND version =
//! $expected AND status IN (<legal sources>)` — exactly one concurrent claim/complete wins
//! (HT04), and `version` is the optimistic-concurrency token the API returns (HT24). Each
//! successful transition appends a `human_task_history` row keyed by the post-write version,
//! in the same transaction.

use sqlx::{PgConnection, PgPool, Row};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::scope::begin_deployment_tx;
use crate::{DeploymentId, PersistenceError, Result};

// Stored `status` values — the ADR §3 state machine. `OPEN` = created, no assignee;
// `ASSIGNED` = assignee set (`owner` non-NULL ⇒ delegation in flight — the spec's "委托中");
// `COMPLETED`/`CANCELLED` terminal.
pub const TASK_OPEN: &str = "OPEN";
pub const TASK_ASSIGNED: &str = "ASSIGNED";
pub const TASK_COMPLETED: &str = "COMPLETED";
pub const TASK_CANCELLED: &str = "CANCELLED";

/// One `human_task` row — the full authoritative record.
#[derive(Debug, Clone)]
pub struct HumanTaskRow {
    pub task_id: Uuid,
    pub deployment: DeploymentId,
    pub tenant_id: String,
    pub instance_id: Uuid,
    pub process_id: String,
    pub process_version: String,
    pub node_id: String,
    pub activity_instance_id: String,
    pub name: String,
    pub status: String,
    pub assignee: Option<String>,
    pub owner: Option<String>,
    pub candidate_users: Vec<String>,
    pub candidate_groups: Vec<String>,
    pub priority: i32,
    pub due_date: Option<OffsetDateTime>,
    pub follow_up_date: Option<OffsetDateTime>,
    pub version: i32,
    pub created_at: OffsetDateTime,
    pub claimed_at: Option<OffsetDateTime>,
    pub assigned_at: Option<OffsetDateTime>,
    pub completed_at: Option<OffsetDateTime>,
    pub cancelled_at: Option<OffsetDateTime>,
    pub cancel_reason: Option<String>,
}

/// The insert payload a park step carries (mirrors `PendingHumanTask` plus the row identity
/// the store mints). `local_variables` starts empty — task-local variables are created only by
/// explicit API writes (SF03-B); the column exists so that write needs no migration.
#[derive(Debug, Clone)]
pub struct NewHumanTask {
    pub instance_id: Uuid,
    pub process_id: String,
    pub process_version: String,
    pub node_id: String,
    pub activity_instance_id: String,
    pub name: String,
    pub assignee: Option<String>,
    pub candidate_users: Vec<String>,
    pub candidate_groups: Vec<String>,
    pub priority: i32,
    pub due_date: Option<OffsetDateTime>,
    pub follow_up_date: Option<OffsetDateTime>,
    pub tenant_id: String,
}

/// The mutating operations the ADR §3 state machine admits. Each variant encodes its legal
/// source states and field effects; [`PgHumanTaskStore::transition_in`] enforces them in SQL.
#[derive(Debug, Clone)]
pub enum TaskOp {
    /// OPEN → ASSIGNED by an eligible candidate (candidate membership is proven by the API
    /// layer; the store requires an un-owned OPEN/ASSIGNED row).
    Claim { assignee: String },
    /// ASSIGNED (un-delegated) → OPEN: the claimer releases it.
    Unclaim,
    /// OPEN/ASSIGNED → ASSIGNED to `assignee`; `owner` carries the previous assignee on a
    /// transfer (原处理人权限撤销 bookkeeping), `None` on a plain assign.
    Assign {
        assignee: String,
        owner: Option<String>,
    },
    /// ASSIGNED → delegated: `owner` = current assignee, `assignee` = the delegate.
    Delegate { assignee: String },
    /// ASSIGNED with `owner` set → resolved back to the owner.
    Resolve,
    /// OPEN/ASSIGNED → COMPLETED. Rides the resume step so status flip and flow advance are
    /// one commit (HT14); `actor` lands in the history detail.
    Complete { actor: Option<String> },
    /// OPEN/ASSIGNED → CANCELLED with `reason` (`INSTANCE_TERMINATED`, `TIMER_BOUNDARY`, …).
    Cancel {
        reason: String,
        actor: Option<String>,
    },
}

/// The task row a [`TaskOp`] moved, plus its pre-write status — what the API/history reports.
#[derive(Debug, Clone)]
pub struct TaskTransition {
    pub task: HumanTaskRow,
    pub from_status: String,
}

pub struct PgHumanTaskStore {
    pool: PgPool,
}

const SQL_INSERT: &str = "INSERT INTO human_task (\
    task_id, deployment_id, tenant_id, instance_id, process_id, process_version, node_id, \
    activity_instance_id, name, status, assignee, owner, candidate_users, candidate_groups, \
    priority, due_date, follow_up_date, local_variables, version, idempotency_key\
) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,'{}'::jsonb,1,$18)";

const SQL_SELECT: &str = "SELECT task_id, deployment_id, tenant_id, instance_id, process_id, \
    process_version, node_id, activity_instance_id, name, status, assignee, owner, \
    candidate_users, candidate_groups, priority, due_date, follow_up_date, version, created_at, \
    claimed_at, assigned_at, completed_at, cancelled_at, cancel_reason FROM human_task";

const SQL_RETURNING: &str = " RETURNING task_id, deployment_id, tenant_id, instance_id, \
    process_id, process_version, node_id, activity_instance_id, name, status, assignee, owner, \
    candidate_users, candidate_groups, priority, due_date, follow_up_date, version, created_at, \
    claimed_at, assigned_at, completed_at, cancelled_at, cancel_reason";

fn row_from(r: &sqlx::postgres::PgRow) -> Result<HumanTaskRow> {
    Ok(HumanTaskRow {
        task_id: r.get("task_id"),
        deployment: DeploymentId::new(r.get::<String, _>("deployment_id"))?,
        tenant_id: r.get("tenant_id"),
        instance_id: r.get("instance_id"),
        process_id: r.get("process_id"),
        process_version: r.get("process_version"),
        node_id: r.get("node_id"),
        activity_instance_id: r.get("activity_instance_id"),
        name: r.get("name"),
        status: r.get("status"),
        assignee: r.get("assignee"),
        owner: r.get("owner"),
        candidate_users: r.get("candidate_users"),
        candidate_groups: r.get("candidate_groups"),
        priority: r.get("priority"),
        due_date: r.get("due_date"),
        follow_up_date: r.get("follow_up_date"),
        version: r.get("version"),
        created_at: r.get("created_at"),
        claimed_at: r.get("claimed_at"),
        assigned_at: r.get("assigned_at"),
        completed_at: r.get("completed_at"),
        cancelled_at: r.get("cancelled_at"),
        cancel_reason: r.get("cancel_reason"),
    })
}

/// Append the history row for a transition. `seq` = the post-write `version` — per-task
/// monotonic by construction (version increments exactly once per admitted transition).
#[allow(clippy::too_many_arguments)]
async fn record_history_in(
    conn: &mut PgConnection,
    deployment: &DeploymentId,
    task_id: Uuid,
    from_status: Option<&str>,
    to_status: &str,
    actor: Option<&str>,
    detail_json: &str,
    version: i32,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO human_task_history \
         (task_id, deployment_id, seq, from_status, to_status, actor, detail_json) \
         VALUES ($1,$2,$3,$4,$5,$6,$7::jsonb)",
    )
    .bind(task_id)
    .bind(deployment.as_str())
    .bind(version)
    .bind(from_status)
    .bind(to_status)
    .bind(actor)
    .bind(detail_json)
    .execute(&mut *conn)
    .await
    .map_err(PersistenceError::db("human_task history"))?;
    Ok(())
}

impl PgHumanTaskStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Insert the task row on a caller's (step) transaction. `task_id` is minted here; the
    /// `idempotency_key` `<instance>:<activity_instance_id>` makes a replayed park of the same
    /// activity fail closed on the unique index rather than double-create.
    pub async fn create_in(
        conn: &mut PgConnection,
        deployment: &DeploymentId,
        task: &NewHumanTask,
    ) -> Result<Uuid> {
        let task_id = Uuid::new_v4();
        let status = if task.assignee.is_some() {
            TASK_ASSIGNED
        } else {
            TASK_OPEN
        };
        sqlx::query(SQL_INSERT)
            .bind(task_id)
            .bind(deployment.as_str())
            .bind(&task.tenant_id)
            .bind(task.instance_id)
            .bind(&task.process_id)
            .bind(&task.process_version)
            .bind(&task.node_id)
            .bind(&task.activity_instance_id)
            .bind(&task.name)
            .bind(status)
            .bind(&task.assignee)
            .bind(Option::<String>::None)
            .bind(&task.candidate_users)
            .bind(&task.candidate_groups)
            .bind(task.priority)
            .bind(task.due_date)
            .bind(task.follow_up_date)
            .bind(format!(
                "{}:{}",
                task.instance_id, task.activity_instance_id
            ))
            .execute(&mut *conn)
            .await
            .map_err(PersistenceError::db("human_task create"))?;
        record_history_in(conn, deployment, task_id, None, status, None, "{}", 1).await?;
        Ok(task_id)
    }

    /// Fetch one task by id (deployment-scoped transaction).
    pub async fn get(
        &self,
        deployment: &DeploymentId,
        task_id: Uuid,
    ) -> Result<Option<HumanTaskRow>> {
        let mut tx = begin_deployment_tx(&self.pool, deployment).await?;
        let row = sqlx::query(&format!(
            "{SQL_SELECT} WHERE deployment_id = $1 AND task_id = $2"
        ))
        .bind(deployment.as_str())
        .bind(task_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(PersistenceError::db("human_task get"))?;
        tx.commit()
            .await
            .map_err(PersistenceError::db("human_task get commit"))?;
        Ok(match &row {
            Some(r) => Some(row_from(r)?),
            None => None,
        })
    }

    /// Every task of one instance (any status) — the cascade/inspection read.
    pub async fn list_for_instance(
        &self,
        deployment: &DeploymentId,
        instance_id: Uuid,
    ) -> Result<Vec<HumanTaskRow>> {
        let mut tx = begin_deployment_tx(&self.pool, deployment).await?;
        let rows = sqlx::query(&format!(
            "{SQL_SELECT} WHERE deployment_id = $1 AND instance_id = $2 ORDER BY created_at"
        ))
        .bind(deployment.as_str())
        .bind(instance_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(PersistenceError::db("human_task list instance"))?;
        tx.commit()
            .await
            .map_err(PersistenceError::db("human_task list commit"))?;
        rows.iter().map(row_from).collect()
    }

    /// Apply `op` to `task_id` on a caller's transaction, under the ADR §3 legal-source rules
    /// and the optimistic-concurrency guard. `expected_version = Some(v)` additionally requires
    /// the row's current version to be `v` (the API's stale-write fence); `None` is for
    /// callers that already hold the row (the step's own sweeps re-read under `FOR UPDATE`).
    ///
    /// `Ok(None)` = the guard matched nothing: no such task, a terminal/already-moved status,
    /// an illegal source state, or a stale version. Callers disambiguate with [`Self::get`];
    /// the task API maps the outcomes to 404/409.
    ///
    /// Every admitted op is a single `UPDATE … RETURNING` plus its history row — atomic with
    /// whatever else the caller's transaction commits (the resume step for `Complete`).
    pub async fn transition_in(
        conn: &mut PgConnection,
        deployment: &DeploymentId,
        task_id: Uuid,
        expected_version: Option<i32>,
        op: &TaskOp,
    ) -> Result<Option<TaskTransition>> {
        // Lock + legality read first: `FOR UPDATE` serialises concurrent ops on this row, and
        // the legal-source check reads the TRUE current state (the version guard alone cannot
        // express "OPEN or ASSIGNED").
        let before = sqlx::query(&format!(
            "{SQL_SELECT} WHERE deployment_id = $1 AND task_id = $2 FOR UPDATE"
        ))
        .bind(deployment.as_str())
        .bind(task_id)
        .fetch_optional(&mut *conn)
        .await
        .map_err(PersistenceError::db("human_task transition read"))?;
        let Some(before_row) = before else {
            return Ok(None);
        };
        let before = row_from(&before_row)?;
        let legal = match op {
            // Claim: only an un-owned task may be claimed (a delegated task is worked by its
            // delegate through Complete/Resolve, never re-claimed).
            TaskOp::Claim { .. } => {
                matches!(before.status.as_str(), TASK_OPEN | TASK_ASSIGNED)
                    && before.owner.is_none()
            }
            TaskOp::Unclaim => before.status == TASK_ASSIGNED && before.owner.is_none(),
            TaskOp::Assign { .. } => matches!(before.status.as_str(), TASK_OPEN | TASK_ASSIGNED),
            TaskOp::Delegate { .. } => {
                before.status == TASK_ASSIGNED
                    && before.assignee.is_some()
                    && before.owner.is_none()
            }
            TaskOp::Resolve => before.status == TASK_ASSIGNED && before.owner.is_some(),
            TaskOp::Complete { .. } | TaskOp::Cancel { .. } => {
                matches!(before.status.as_str(), TASK_OPEN | TASK_ASSIGNED)
            }
        };
        if !legal || expected_version.is_some_and(|v| v != before.version) {
            return Ok(None);
        }

        // One guarded UPDATE per op — the WHERE re-asserts deployment + task + version so a
        // row that moved between the lock read and here (impossible under FOR UPDATE, but the
        // guard is the contract) still loses cleanly.
        let actor = match op {
            TaskOp::Complete { actor } | TaskOp::Cancel { actor, .. } => actor.as_deref(),
            _ => None,
        };
        let detail_json = match op {
            TaskOp::Assign { assignee, owner } => format!(
                "{{\"assignee\":{},\"owner\":{}}}",
                serde_json::to_string(assignee).unwrap_or_else(|_| "null".into()),
                serde_json::to_string(owner).unwrap_or_else(|_| "null".into())
            ),
            TaskOp::Delegate { assignee } => format!(
                "{{\"delegate\":{}}}",
                serde_json::to_string(assignee).unwrap_or_else(|_| "null".into())
            ),
            TaskOp::Cancel { reason, .. } => format!(
                "{{\"reason\":{}}}",
                serde_json::to_string(reason).unwrap_or_else(|_| "null".into())
            ),
            _ => "{}".to_string(),
        };

        macro_rules! update {
            ($sql:literal, $($b:expr),* $(,)?) => {{
                let sql = format!("{}{}", $sql, SQL_RETURNING);
                let q = sqlx::query(sql.as_str())
                    .bind(deployment.as_str())
                    .bind(task_id)
                    .bind(before.version)
                    $(.bind($b))*;
                q.fetch_optional(&mut *conn)
                    .await
                    .map_err(PersistenceError::db("human_task transition update"))?
            }};
        }
        let updated = match op {
            TaskOp::Claim { assignee } => update!(
                "UPDATE human_task SET status = 'ASSIGNED', assignee = $4, owner = NULL, \
                 claimed_at = COALESCE(claimed_at, CURRENT_TIMESTAMP), \
                 assigned_at = CURRENT_TIMESTAMP, version = version + 1 \
                 WHERE deployment_id = $1 AND task_id = $2 AND version = $3 \
                 AND status IN ('OPEN','ASSIGNED') AND owner IS NULL",
                assignee,
            ),
            TaskOp::Unclaim => update!(
                "UPDATE human_task SET status = 'OPEN', assignee = NULL, owner = NULL, \
                 version = version + 1 \
                 WHERE deployment_id = $1 AND task_id = $2 AND version = $3 \
                 AND status = 'ASSIGNED' AND owner IS NULL",
            ),
            TaskOp::Assign { assignee, owner } => update!(
                "UPDATE human_task SET status = 'ASSIGNED', assignee = $4, owner = $5, \
                 assigned_at = CURRENT_TIMESTAMP, version = version + 1 \
                 WHERE deployment_id = $1 AND task_id = $2 AND version = $3 \
                 AND status IN ('OPEN','ASSIGNED')",
                assignee,
                owner,
            ),
            TaskOp::Delegate { assignee } => update!(
                "UPDATE human_task SET status = 'ASSIGNED', owner = assignee, \
                 assignee = $4, assigned_at = CURRENT_TIMESTAMP, version = version + 1 \
                 WHERE deployment_id = $1 AND task_id = $2 AND version = $3 \
                 AND status = 'ASSIGNED' AND owner IS NULL AND assignee IS NOT NULL",
                assignee,
            ),
            TaskOp::Resolve => update!(
                "UPDATE human_task SET assignee = owner, owner = NULL, \
                 assigned_at = CURRENT_TIMESTAMP, version = version + 1 \
                 WHERE deployment_id = $1 AND task_id = $2 AND version = $3 \
                 AND status = 'ASSIGNED' AND owner IS NOT NULL",
            ),
            TaskOp::Complete { .. } => update!(
                "UPDATE human_task SET status = 'COMPLETED', completed_at = CURRENT_TIMESTAMP, \
                 version = version + 1 \
                 WHERE deployment_id = $1 AND task_id = $2 AND version = $3 \
                 AND status IN ('OPEN','ASSIGNED')",
            ),
            TaskOp::Cancel { .. } => update!(
                "UPDATE human_task SET status = 'CANCELLED', cancelled_at = CURRENT_TIMESTAMP, \
                 cancel_reason = $4, version = version + 1 \
                 WHERE deployment_id = $1 AND task_id = $2 AND version = $3 \
                 AND status IN ('OPEN','ASSIGNED')",
                match op {
                    TaskOp::Cancel { reason, .. } => reason.as_str(),
                    _ => unreachable!(),
                },
            ),
        };
        let Some(updated) = updated else {
            return Ok(None);
        };
        let task = row_from(&updated)?;
        record_history_in(
            conn,
            deployment,
            task_id,
            Some(&before.status),
            &task.status,
            actor,
            &detail_json,
            task.version,
        )
        .await?;
        Ok(Some(TaskTransition {
            task,
            from_status: before.status,
        }))
    }

    /// Cancel every still-open task of `instance_id` on a caller's transaction — the step
    /// commit's terminal/boundary sweep (HT15/HT16). Returns the number cancelled; each gets
    /// its history row. `reason` is a stable code (`INSTANCE_TERMINATED`, `TIMER_BOUNDARY`).
    pub async fn cancel_open_for_instance_in(
        conn: &mut PgConnection,
        deployment: &DeploymentId,
        instance_id: Uuid,
        reason: &str,
    ) -> Result<u64> {
        // Lock the open rows, then transition each through the same guarded path so history
        // and version semantics stay identical to an API-driven cancel.
        let open: Vec<Uuid> = sqlx::query_scalar(
            "SELECT task_id FROM human_task \
             WHERE deployment_id = $1 AND instance_id = $2 \
             AND status IN ('OPEN','ASSIGNED') FOR UPDATE",
        )
        .bind(deployment.as_str())
        .bind(instance_id)
        .fetch_all(&mut *conn)
        .await
        .map_err(PersistenceError::db("human_task cancel sweep read"))?;
        let mut cancelled = 0u64;
        for task_id in open {
            if Self::transition_in(
                conn,
                deployment,
                task_id,
                None,
                &TaskOp::Cancel {
                    reason: reason.to_string(),
                    actor: None,
                },
            )
            .await?
            .is_some()
            {
                cancelled += 1;
            }
        }
        Ok(cancelled)
    }

    /// Cancel the open task parked at `node_id` for `instance_id` — a wait resolved by a
    /// non-task cause (timer boundary, migration). `activity_instance_id` fences to the
    /// CURRENT activation when provided, so a stale sweep cannot cancel a newer incarnation.
    pub async fn cancel_open_for_node_in(
        conn: &mut PgConnection,
        deployment: &DeploymentId,
        instance_id: Uuid,
        node_id: &str,
        activity_instance_id: Option<&str>,
        reason: &str,
    ) -> Result<u64> {
        let open: Vec<Uuid> = sqlx::query_scalar(
            "SELECT task_id FROM human_task \
             WHERE deployment_id = $1 AND instance_id = $2 AND node_id = $3 \
             AND status IN ('OPEN','ASSIGNED') \
             AND ($4::text IS NULL OR activity_instance_id = $4) FOR UPDATE",
        )
        .bind(deployment.as_str())
        .bind(instance_id)
        .bind(node_id)
        .bind(activity_instance_id)
        .fetch_all(&mut *conn)
        .await
        .map_err(PersistenceError::db("human_task cancel node read"))?;
        let mut cancelled = 0u64;
        for task_id in open {
            if Self::transition_in(
                conn,
                deployment,
                task_id,
                None,
                &TaskOp::Cancel {
                    reason: reason.to_string(),
                    actor: None,
                },
            )
            .await?
            .is_some()
            {
                cancelled += 1;
            }
        }
        Ok(cancelled)
    }
}

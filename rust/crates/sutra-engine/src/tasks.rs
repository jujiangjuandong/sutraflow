//! The managed human-task API (`/deployments/{id}/tasks/*`, SF03-B/C —
//! `docs/SF03-HUMAN-TASK-ADR.md`).
//!
//! Every route is deployment-scoped because the store is: `human_task` rows are
//! deployment-RLS'd, so the deployment id is part of the path, never a filter the
//! caller can widen.
//!
//! ## Identity and authorization (SF03-C)
//!
//! The caller's identity comes ONLY from the verified bearer token's claims — never
//! from the request body (an `actor`/`assignee` body field can name the TARGET of an
//! assign/delegate, but the ACTOR is always the token's `sub`). Authentication reuses
//! the admin surface's OIDC configuration (`sutra.admin.oidc.*`): any valid token from
//! the issuer is accepted here — the `sutra-admin` scope is NOT required, because task
//! workers are not administrators. Authorization is per-task:
//!
//! * **Tenant** — `task.tenant_id` must equal the principal's tenant claim; a principal
//!   with no tenant claim sees only tasks whose tenant is empty (none in practice), so
//!   the default is deny. `DevOpen` (dev-only posture) gets an unrestricted synthetic
//!   principal.
//! * **Read** (get/list/history/comments/links) — any principal of the task's tenant.
//! * **Claim** — the principal must be reachable: `candidate_users` member, or member
//!   of a `candidate_groups` entry (via the [`TaskIdentityProvider`]), or already the
//!   assignee. Two concurrent claims serialize on the row's `FOR UPDATE` + version
//!   guard — exactly one wins (HT04).
//! * **Complete** — only the CURRENT assignee (the delegate while a delegation is in
//!   flight; the owner must [`resolve`](Self::op_resolve) first). The flip and the
//!   flow resume are one step commit (HT14); a repeated complete fails closed (HT07).
//! * **Unclaim / assign / delegate / resolve** — the current assignee (or, on an
//!   unassigned OPEN task, an eligible candidate claiming via `assign`).
//!
//! ## Identity Provider SPI
//!
//! [`TaskIdentityProvider`] is the seam an external platform implements (user identity,
//! group membership, role mapping, tenant context). Providers `inventory::submit!` a
//! [`TaskIdentityProviderEntry`]; the FIRST registered provider wins, else the built-in
//! [`ClaimsIdentityProvider`] reads `sub`/`groups`/`tenant`-family claims. The engine
//! core names no vendor.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use axum::Router;
use serde::Deserialize;
use serde_json::{json, Value};
use sutra_channels::dispatch::TaskResumeRequest;
use sutra_persistence::scope::begin_deployment_tx;
use sutra_persistence::stores::{
    HumanTaskFilter, HumanTaskRow, PgHumanTaskStore, TaskOp, TASK_ASSIGNED, TASK_CANCELLED,
    TASK_COMPLETED, TASK_OPEN,
};
use sutra_persistence::{DeploymentId as PersistDeploymentId, PersistenceError};
use uuid::Uuid;

use crate::admin::{strip_bearer_prefix, AdminDecision, AdminGate, OidcVerifier};

// ===== Identity Provider SPI =====

/// The resolved caller identity — built ONLY from verified token claims by the active
/// [`TaskIdentityProvider`]. `tenant_id = None` means "no tenant context": the service
/// then matches only tasks with an empty tenant (deny-by-default for real deployments).
#[derive(Debug, Clone)]
pub struct TaskPrincipal {
    /// The caller's user id (the token's `sub` under the default provider).
    pub user_id: String,
    pub display_name: Option<String>,
    /// The caller's group memberships, for `candidate_groups` authorization.
    pub groups: Vec<String>,
    pub tenant_id: Option<String>,
}

/// The Identity Provider SPI (SF03-C): how verified token claims become a
/// [`TaskPrincipal`] and how group membership is answered. External platforms
/// implement this and `inventory::submit!` a [`TaskIdentityProviderEntry`]; the first
/// registered provider is used, else [`ClaimsIdentityProvider`].
#[async_trait::async_trait]
pub trait TaskIdentityProvider: Send + Sync {
    /// Build the principal from the verified JWT claims.
    async fn principal(&self, claims: &Value) -> Result<TaskPrincipal, String>;
    /// Whether `principal` belongs to `group`. Default: the principal's own group set —
    /// providers backed by a live directory override this.
    async fn in_group(&self, principal: &TaskPrincipal, group: &str) -> bool {
        principal.groups.iter().any(|g| g == group)
    }
}

/// The self-registration record an external IdP `inventory::submit!`s.
pub struct TaskIdentityProviderEntry {
    pub name: &'static str,
    pub build: fn() -> Arc<dyn TaskIdentityProvider>,
}

inventory::collect!(TaskIdentityProviderEntry);

/// The built-in provider: claims-only. `sub` → user; `groups` (JSON array or
/// space-delimited string) → groups; `tenant`/`tenant_id`/`org_id` → tenant;
/// `name`/`preferred_username`/`email` → display.
pub struct ClaimsIdentityProvider;

#[async_trait::async_trait]
impl TaskIdentityProvider for ClaimsIdentityProvider {
    async fn principal(&self, claims: &Value) -> Result<TaskPrincipal, String> {
        let user_id = claims
            .get("sub")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "token carries no 'sub' claim".to_string())?
            .to_string();
        let groups = match claims.get("groups") {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
            Some(Value::String(s)) => s.split_whitespace().map(str::to_string).collect(),
            _ => Vec::new(),
        };
        let tenant_id = ["tenant", "tenant_id", "org_id"]
            .iter()
            .find_map(|k| claims.get(*k).and_then(Value::as_str))
            .map(str::to_string);
        let display_name = ["name", "preferred_username", "email"]
            .iter()
            .find_map(|k| claims.get(*k).and_then(Value::as_str))
            .map(str::to_string);
        Ok(TaskPrincipal {
            user_id,
            display_name,
            groups,
            tenant_id,
        })
    }
}

/// The active provider: first `inventory` submission wins, else claims-only.
pub fn identity_provider() -> Arc<dyn TaskIdentityProvider> {
    inventory::iter::<TaskIdentityProviderEntry>()
        .next()
        .map(|e| (e.build)())
        .unwrap_or_else(|| Arc::new(ClaimsIdentityProvider))
}

// ===== Gate =====

/// The task API's auth posture — resolved from the SAME `sutra.admin.*` config as the
/// admin surface, minus the admin-role requirement. `ApiKey` is rejected outright: a
/// static secret carries no per-caller identity, and every task op needs one.
#[derive(Clone)]
pub(crate) enum TaskGate {
    /// `sutra.admin.oidc.dev-disabled=true` — synthetic dev principal (dev only).
    DevOpen,
    /// No usable auth config — every request fails closed (503).
    Unconfigured,
    /// Static-secret admin auth — carries no identity; tasks refuse it (403).
    ApiKey,
    /// Bearer JWT verified against the admin OIDC config; claims → principal.
    Oidc(Arc<OidcVerifier>),
}

impl TaskGate {
    pub(crate) fn from_admin_gate(gate: &AdminGate) -> TaskGate {
        match gate {
            AdminGate::DevOpen => TaskGate::DevOpen,
            AdminGate::Unconfigured => TaskGate::Unconfigured,
            AdminGate::ApiKey(_) => TaskGate::ApiKey,
            AdminGate::Oidc(v) => TaskGate::Oidc(Arc::clone(v)),
        }
    }

    /// Resolve the request's principal, or the HTTP error to return.
    async fn principal(&self, headers: &HeaderMap) -> Result<TaskPrincipal, Response> {
        match self {
            TaskGate::DevOpen => Ok(TaskPrincipal {
                user_id: "dev".to_string(),
                display_name: Some("dev-open".to_string()),
                groups: Vec::new(),
                // Dev posture is unrestricted (dev/compose only — logged loudly at boot).
                tenant_id: None,
            }),
            TaskGate::Unconfigured => Err(err_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "task API is unconfigured (no sutra.admin.auth.*/oidc.* auth)",
            )),
            TaskGate::ApiKey => Err(err_response(
                StatusCode::FORBIDDEN,
                "the task API requires an identity-bearing credential (OIDC bearer); \
                 the static admin key carries no caller identity",
            )),
            TaskGate::Oidc(verifier) => {
                let Some(token) = bearer_token(headers) else {
                    return Err(err_response(
                        StatusCode::UNAUTHORIZED,
                        "missing bearer token",
                    ));
                };
                let claims = verifier.verify_claims(token).await.map_err(|d| match d {
                    AdminDecision::Unauthenticated(m) => err_response(StatusCode::UNAUTHORIZED, m),
                    _ => err_response(StatusCode::FORBIDDEN, "forbidden"),
                })?;
                identity_provider()
                    .principal(&claims)
                    .await
                    .map_err(|m| err_response(StatusCode::UNAUTHORIZED, &m))
            }
        }
    }
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(strip_bearer_prefix)
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

// ===== Service =====

struct TaskService {
    pool: sqlx::PgPool,
    engine: Option<sutra_channels::EngineHandle>,
    gate: TaskGate,
    idp: Arc<dyn TaskIdentityProvider>,
    /// The durable audit spool `TASK_*` events project through (SF03-E). `None` on a
    /// persistence-less/test wiring — transitions still commit, nothing is projected.
    audit: Option<sutra_channels::AuditSpoolSender>,
}

#[derive(Debug, Deserialize)]
struct ListQuery {
    /// `todo` (OPEN+ASSIGNED, default) | `done` (COMPLETED+CANCELLED) | `all`.
    status: Option<String>,
    /// `mine` (assignee/owner = caller) | `candidates` (caller may claim) — combinable
    /// with `status`; default for `todo` is candidates+mine visibility is tenant-wide.
    view: Option<String>,
    node_id: Option<String>,
    instance_id: Option<String>,
    name_contains: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct AssigneeBody {
    assignee: String,
}

#[derive(Debug, Deserialize)]
struct CommentBody {
    body: String,
}

#[derive(Debug, Deserialize)]
struct LinkBody {
    kind: String,
    value: String,
}

#[derive(Debug, Deserialize)]
struct VariablesBody {
    /// The whole local-variables object — replaced atomically. Must be a JSON object.
    variables: Value,
}

#[derive(Debug, Deserialize)]
struct CompleteBody {
    /// The task row's `version` the caller read — the optimistic-concurrency fence.
    version: Option<i32>,
}

fn err_response(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

fn store_err(e: &PersistenceError) -> Response {
    match e {
        PersistenceError::InvalidArgument(m) => err_response(StatusCode::BAD_REQUEST, m),
        _ => err_response(StatusCode::INTERNAL_SERVER_ERROR, "task store failure"),
    }
}

impl TaskService {
    /// The tenant scope a principal may see: its tenant claim, or unrestricted under
    /// `DevOpen` (tenant_id None + dev posture — the only None-tenant principal).
    fn tenant_matches(&self, task: &HumanTaskRow, principal: &TaskPrincipal) -> bool {
        match (&principal.tenant_id, self.gate_devopen()) {
            (Some(t), _) => task.tenant_id == *t,
            (None, true) => true,
            (None, false) => task.tenant_id.is_empty(),
        }
    }

    fn gate_devopen(&self) -> bool {
        matches!(self.gate, TaskGate::DevOpen)
    }

    /// Candidate eligibility: named user, or member of a candidate group (IdP answer).
    async fn eligible(&self, task: &HumanTaskRow, principal: &TaskPrincipal) -> bool {
        if task.candidate_users.iter().any(|u| u == &principal.user_id) {
            return true;
        }
        for g in &task.candidate_groups {
            if self.idp.in_group(principal, g).await {
                return true;
            }
        }
        false
    }

    async fn get_authorized(
        &self,
        deployment: &PersistDeploymentId,
        task_id: Uuid,
        principal: &TaskPrincipal,
    ) -> Result<HumanTaskRow, Response> {
        let store = PgHumanTaskStore::new(self.pool.clone());
        let task = store
            .get(deployment, task_id)
            .await
            .map_err(|e| store_err(&e))?
            .ok_or_else(|| err_response(StatusCode::NOT_FOUND, "task not found"))?;
        // Cross-tenant reads answer 404, not 403 — existence is not leaked (HT11).
        if !self.tenant_matches(&task, principal) {
            return Err(err_response(StatusCode::NOT_FOUND, "task not found"));
        }
        Ok(task)
    }

    async fn transition(
        &self,
        deployment: &PersistDeploymentId,
        task_id: Uuid,
        expected_version: Option<i32>,
        op: TaskOp,
        actor: &str,
    ) -> Result<sutra_persistence::stores::TaskTransition, Response> {
        let event_type = event_type_for(&op);
        let detail = op_detail(&op);
        let mut tx = begin_deployment_tx(&self.pool, deployment)
            .await
            .map_err(|e| store_err(&e))?;
        let out =
            PgHumanTaskStore::transition_in(&mut tx, deployment, task_id, expected_version, &op)
                .await
                .map_err(|e| store_err(&e))?;
        tx.commit()
            .await
            .map_err(|_| err_response(StatusCode::INTERNAL_SERVER_ERROR, "task store failure"))?;
        let out = out.ok_or_else(|| {
            err_response(
                StatusCode::CONFLICT,
                "task state does not admit this operation (illegal source state or stale version)",
            )
        })?;
        // SF03-E: the committed transition projects into the audit journal. Post-commit and
        // best-effort — the row is authoritative; a projection failure is logged inside.
        let entry = crate::task_audit::TaskAuditEntry::transitioned(
            event_type,
            &out,
            Some(actor.to_string()),
            detail,
        );
        if let Err(e) = crate::task_audit::emit_task_audit(
            &self.pool,
            self.audit.as_ref(),
            deployment,
            out.task.instance_id,
            vec![entry],
        )
        .await
        {
            tracing::warn!(
                task_id = %task_id,
                error = %e,
                "TASK_* audit projection failed after a committed task transition"
            );
        }
        Ok(out)
    }
}

/// The `TASK_*` event type an API op projects to (SF03-E §6). `Unclaim` gets its own
/// type — the spec's seven cover the lifecycle, and "returned to OPEN" is none of
/// ASSIGNED/CLAIMED.
fn event_type_for(op: &TaskOp) -> &'static str {
    match op {
        TaskOp::Claim { .. } => "TASK_CLAIMED",
        TaskOp::Unclaim => "TASK_UNCLAIMED",
        TaskOp::Assign { .. } => "TASK_ASSIGNED",
        TaskOp::Delegate { .. } => "TASK_DELEGATED",
        TaskOp::Resolve => "TASK_RESOLVED",
        TaskOp::Complete { .. } => "TASK_COMPLETED",
        TaskOp::Cancel { .. } => "TASK_CANCELLED",
    }
}

/// Op-specific payload detail merged into the event's `payload_json`.
fn op_detail(op: &TaskOp) -> Value {
    match op {
        TaskOp::Claim { assignee } => json!({ "op": "claim", "assignee": assignee }),
        TaskOp::Unclaim => json!({ "op": "unclaim" }),
        TaskOp::Assign { assignee, owner } => json!({
            "op": if owner.is_some() { "transfer" } else { "assign" },
            "assignee": assignee,
            "owner": owner,
        }),
        TaskOp::Delegate { assignee } => json!({ "op": "delegate", "assignee": assignee }),
        TaskOp::Resolve => json!({ "op": "resolve" }),
        TaskOp::Complete { .. } => json!({ "op": "complete" }),
        TaskOp::Cancel { reason, .. } => json!({ "op": "cancel", "reason": reason }),
    }
}

// ===== Handlers =====

async fn authenticate(
    State(service): State<Arc<TaskService>>,
    headers: HeaderMap,
) -> Result<TaskPrincipal, Response> {
    service.gate.principal(&headers).await
}

async fn list_tasks(
    State(service): State<Arc<TaskService>>,
    Path(deployment): Path<String>,
    headers: HeaderMap,
    Query(q): Query<ListQuery>,
) -> Result<Response, Response> {
    let principal = authenticate(State(service.clone()), headers).await?;
    let dep = PersistDeploymentId::new(deployment)
        .map_err(|e| err_response(StatusCode::BAD_REQUEST, &e.to_string()))?;
    let statuses = match q.status.as_deref().unwrap_or("todo") {
        "todo" => vec![TASK_OPEN.to_string(), TASK_ASSIGNED.to_string()],
        "done" => vec![TASK_COMPLETED.to_string(), TASK_CANCELLED.to_string()],
        "all" => vec![],
        other => {
            return Err(err_response(
                StatusCode::BAD_REQUEST,
                &format!("unknown status filter '{other}' (todo|done|all)"),
            ))
        }
    };
    let mut filter = HumanTaskFilter {
        tenant_id: principal.tenant_id.clone().or_else(|| {
            // DevOpen's unrestricted principal: no tenant predicate at all.
            service
                .gate_devopen()
                .then(String::new)
                .map(|_| String::new())
        }),
        statuses,
        node_id: q.node_id,
        instance_id: q.instance_id.and_then(|s| Uuid::parse_str(&s).ok()),
        name_contains: q.name_contains,
        ..Default::default()
    };
    // DevOpen: leave tenant_id None ⇒ no tenant predicate (unrestricted dev posture).
    if service.gate_devopen() {
        filter.tenant_id = None;
    }
    match q.view.as_deref() {
        Some("mine") => filter.involved_user = Some(principal.user_id.clone()),
        Some("candidates") => {
            filter.candidate_user = Some(principal.user_id.clone());
            filter.candidate_groups = principal.groups.clone();
        }
        None => {}
        Some(other) => {
            return Err(err_response(
                StatusCode::BAD_REQUEST,
                &format!("unknown view '{other}' (mine|candidates)"),
            ))
        }
    }
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let offset = q.offset.unwrap_or(0).max(0);
    let store = PgHumanTaskStore::new(service.pool.clone());
    let (rows, total) = tokio::try_join!(
        store.list_page(&dep, &filter, limit, offset),
        store.count_page(&dep, &filter),
    )
    .map_err(|e| store_err(&e))?;
    Ok(Json(json!({
        "tasks": rows.iter().map(task_json).collect::<Vec<_>>(),
        "total": total,
        "limit": limit,
        "offset": offset,
    }))
    .into_response())
}

fn task_json(t: &HumanTaskRow) -> Value {
    json!({
        "taskId": t.task_id,
        "deployment": t.deployment.as_str(),
        "tenantId": t.tenant_id,
        "instanceId": t.instance_id,
        "processId": t.process_id,
        "processVersion": t.process_version,
        "nodeId": t.node_id,
        "activityInstanceId": t.activity_instance_id,
        "name": t.name,
        "status": t.status,
        "assignee": t.assignee,
        "owner": t.owner,
        "candidateUsers": t.candidate_users,
        "candidateGroups": t.candidate_groups,
        "priority": t.priority,
        "dueDate": t.due_date,
        "followUpDate": t.follow_up_date,
        "version": t.version,
        "createdAt": t.created_at,
        "claimedAt": t.claimed_at,
        "assignedAt": t.assigned_at,
        "completedAt": t.completed_at,
        "cancelledAt": t.cancelled_at,
        "cancelReason": t.cancel_reason,
    })
}

async fn get_task(
    State(service): State<Arc<TaskService>>,
    Path((deployment, task_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let principal = authenticate(State(service.clone()), headers).await?;
    let dep = parse_dep(&deployment)?;
    let id = parse_task_id(&task_id)?;
    let task = service.get_authorized(&dep, id, &principal).await?;
    Ok(Json(task_json(&task)).into_response())
}

async fn claim_task(
    State(service): State<Arc<TaskService>>,
    Path((deployment, task_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let principal = authenticate(State(service.clone()), headers).await?;
    let dep = parse_dep(&deployment)?;
    let id = parse_task_id(&task_id)?;
    let task = service.get_authorized(&dep, id, &principal).await?;
    if !service.eligible(&task, &principal).await {
        return Err(err_response(
            StatusCode::FORBIDDEN,
            "caller is not an eligible candidate for this task",
        ));
    }
    if task.assignee.as_deref() == Some(principal.user_id.as_str()) {
        return Err(err_response(
            StatusCode::CONFLICT,
            "task is already assigned to you",
        ));
    }
    let t = service
        .transition(
            &dep,
            id,
            Some(task.version),
            TaskOp::Claim {
                assignee: principal.user_id.clone(),
            },
            &principal.user_id,
        )
        .await?;
    Ok(Json(task_json(&t.task)).into_response())
}

async fn unclaim_task(
    State(service): State<Arc<TaskService>>,
    Path((deployment, task_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let principal = authenticate(State(service.clone()), headers).await?;
    let dep = parse_dep(&deployment)?;
    let id = parse_task_id(&task_id)?;
    let task = service.get_authorized(&dep, id, &principal).await?;
    require_assignee(&task, &principal)?;
    let t = service
        .transition(
            &dep,
            id,
            Some(task.version),
            TaskOp::Unclaim,
            &principal.user_id,
        )
        .await?;
    Ok(Json(task_json(&t.task)).into_response())
}

async fn assign_task(
    State(service): State<Arc<TaskService>>,
    Path((deployment, task_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<AssigneeBody>,
) -> Result<Response, Response> {
    let principal = authenticate(State(service.clone()), headers).await?;
    let dep = parse_dep(&deployment)?;
    let id = parse_task_id(&task_id)?;
    let task = service.get_authorized(&dep, id, &principal).await?;
    // The current processor assigns onward; on an unclaimed OPEN task an eligible
    // candidate may name the first assignee.
    let is_processor = task.assignee.as_deref() == Some(principal.user_id.as_str());
    if !is_processor && (task.status != TASK_OPEN || !service.eligible(&task, &principal).await) {
        return Err(err_response(
            StatusCode::FORBIDDEN,
            "only the current assignee (or an eligible candidate on an open task) may assign",
        ));
    }
    // A transfer BY the current processor carries the previous assignee as owner — the
    // 原处理人权限撤销 bookkeeping the ADR specifies.
    let owner = if is_processor && task.assignee.is_some() {
        task.assignee.clone()
    } else {
        None
    };
    let t = service
        .transition(
            &dep,
            id,
            Some(task.version),
            TaskOp::Assign {
                assignee: body.assignee,
                owner,
            },
            &principal.user_id,
        )
        .await?;
    Ok(Json(task_json(&t.task)).into_response())
}

async fn delegate_task(
    State(service): State<Arc<TaskService>>,
    Path((deployment, task_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<AssigneeBody>,
) -> Result<Response, Response> {
    let principal = authenticate(State(service.clone()), headers).await?;
    let dep = parse_dep(&deployment)?;
    let id = parse_task_id(&task_id)?;
    let task = service.get_authorized(&dep, id, &principal).await?;
    require_assignee(&task, &principal)?;
    let t = service
        .transition(
            &dep,
            id,
            Some(task.version),
            TaskOp::Delegate {
                assignee: body.assignee,
            },
            &principal.user_id,
        )
        .await?;
    Ok(Json(task_json(&t.task)).into_response())
}

async fn resolve_task(
    State(service): State<Arc<TaskService>>,
    Path((deployment, task_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let principal = authenticate(State(service.clone()), headers).await?;
    let dep = parse_dep(&deployment)?;
    let id = parse_task_id(&task_id)?;
    let task = service.get_authorized(&dep, id, &principal).await?;
    // The DELEGATE (current assignee while owner is set) resolves back to the owner.
    require_assignee(&task, &principal)?;
    let t = service
        .transition(
            &dep,
            id,
            Some(task.version),
            TaskOp::Resolve,
            &principal.user_id,
        )
        .await?;
    Ok(Json(task_json(&t.task)).into_response())
}

async fn complete_task(
    State(service): State<Arc<TaskService>>,
    Path((deployment, task_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Option<Json<CompleteBody>>,
) -> Result<Response, Response> {
    let principal = authenticate(State(service.clone()), headers).await?;
    let dep = parse_dep(&deployment)?;
    let id = parse_task_id(&task_id)?;
    let task = service.get_authorized(&dep, id, &principal).await?;
    require_assignee(&task, &principal)?;
    let expected_version = body.and_then(|b| b.0.version).or(Some(task.version));
    // The resume: task flip + flow advance in ONE commit. The engine handle routes to the
    // instance's owner shard; a repeated complete finds the terminal row and the step
    // fails closed (HT07).
    let Some(engine) = &service.engine else {
        return Err(err_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "no engine handle — task completion cannot resume the instance",
        ));
    };
    let outcome = engine
        .resume_for_task(TaskResumeRequest {
            deployment: sutra_executor::DeploymentId::of(dep.as_str())
                .map_err(|e| err_response(StatusCode::BAD_REQUEST, &e.to_string()))?,
            instance_id: task.instance_id.to_string(),
            task_id: task.task_id.to_string(),
            node_id: task.node_id.clone(),
            activity_instance_id: Some(task.activity_instance_id.clone()),
            expected_version,
            actor: Some(principal.user_id.clone()),
            tenant: Some(task.tenant_id.clone()),
        })
        .await
        .map_err(|d| err_response(StatusCode::CONFLICT, &format!("{}: {}", d.code, d.message)))?;
    let _ = outcome;
    // Re-read: the completing commit already flipped the row.
    let store = PgHumanTaskStore::new(service.pool.clone());
    let updated = store
        .get(&dep, id)
        .await
        .map_err(|e| store_err(&e))?
        .ok_or_else(|| err_response(StatusCode::NOT_FOUND, "task not found"))?;
    Ok(Json(task_json(&updated)).into_response())
}

#[allow(clippy::result_large_err)] // tiny guard helpers; boxing the error buys nothing here
fn require_assignee(task: &HumanTaskRow, principal: &TaskPrincipal) -> Result<(), Response> {
    if task.assignee.as_deref() != Some(principal.user_id.as_str()) {
        return Err(err_response(
            StatusCode::FORBIDDEN,
            "only the current assignee may perform this operation",
        ));
    }
    Ok(())
}

async fn task_history(
    State(service): State<Arc<TaskService>>,
    Path((deployment, task_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let principal = authenticate(State(service.clone()), headers).await?;
    let dep = parse_dep(&deployment)?;
    let id = parse_task_id(&task_id)?;
    service.get_authorized(&dep, id, &principal).await?;
    let store = PgHumanTaskStore::new(service.pool.clone());
    let rows = store.history(&dep, id).await.map_err(|e| store_err(&e))?;
    Ok(Json(json!({
        "history": rows.iter().map(|h| json!({
            "seq": h.seq,
            "fromStatus": h.from_status,
            "toStatus": h.to_status,
            "actor": h.actor,
            "detail": h.detail_json,
            "at": h.at,
        })).collect::<Vec<_>>()
    }))
    .into_response())
}

async fn list_comments(
    State(service): State<Arc<TaskService>>,
    Path((deployment, task_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let principal = authenticate(State(service.clone()), headers).await?;
    let dep = parse_dep(&deployment)?;
    let id = parse_task_id(&task_id)?;
    service.get_authorized(&dep, id, &principal).await?;
    let store = PgHumanTaskStore::new(service.pool.clone());
    let rows = store.comments(&dep, id).await.map_err(|e| store_err(&e))?;
    Ok(Json(json!({
        "comments": rows.iter().map(|c| json!({
            "seq": c.seq, "author": c.author, "body": c.body, "createdAt": c.created_at,
        })).collect::<Vec<_>>()
    }))
    .into_response())
}

async fn add_comment(
    State(service): State<Arc<TaskService>>,
    Path((deployment, task_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<CommentBody>,
) -> Result<Response, Response> {
    let principal = authenticate(State(service.clone()), headers).await?;
    let dep = parse_dep(&deployment)?;
    let id = parse_task_id(&task_id)?;
    service.get_authorized(&dep, id, &principal).await?;
    if body.body.trim().is_empty() {
        return Err(err_response(
            StatusCode::BAD_REQUEST,
            "comment body is empty",
        ));
    }
    let mut tx = begin_deployment_tx(&service.pool, &dep)
        .await
        .map_err(|e| store_err(&e))?;
    PgHumanTaskStore::add_comment_in(&mut tx, &dep, id, &principal.user_id, body.body.trim())
        .await
        .map_err(|e| store_err(&e))?;
    tx.commit()
        .await
        .map_err(|_| err_response(StatusCode::INTERNAL_SERVER_ERROR, "task store failure"))?;
    Ok(StatusCode::CREATED.into_response())
}

async fn list_links(
    State(service): State<Arc<TaskService>>,
    Path((deployment, task_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let principal = authenticate(State(service.clone()), headers).await?;
    let dep = parse_dep(&deployment)?;
    let id = parse_task_id(&task_id)?;
    service.get_authorized(&dep, id, &principal).await?;
    let store = PgHumanTaskStore::new(service.pool.clone());
    let rows = store
        .identity_links(&dep, id)
        .await
        .map_err(|e| store_err(&e))?;
    Ok(Json(json!({
        "links": rows.iter().map(|l| json!({
            "seq": l.seq, "kind": l.kind, "value": l.value, "createdAt": l.created_at,
        })).collect::<Vec<_>>()
    }))
    .into_response())
}

async fn add_link(
    State(service): State<Arc<TaskService>>,
    Path((deployment, task_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<LinkBody>,
) -> Result<Response, Response> {
    let principal = authenticate(State(service.clone()), headers).await?;
    let dep = parse_dep(&deployment)?;
    let id = parse_task_id(&task_id)?;
    service.get_authorized(&dep, id, &principal).await?;
    if !matches!(body.kind.as_str(), "USER" | "GROUP") {
        return Err(err_response(
            StatusCode::BAD_REQUEST,
            "identity link kind must be USER or GROUP",
        ));
    }
    if body.value.trim().is_empty() {
        return Err(err_response(
            StatusCode::BAD_REQUEST,
            "identity link value is empty",
        ));
    }
    let mut tx = begin_deployment_tx(&service.pool, &dep)
        .await
        .map_err(|e| store_err(&e))?;
    PgHumanTaskStore::add_identity_link_in(&mut tx, &dep, id, &body.kind, body.value.trim())
        .await
        .map_err(|e| store_err(&e))?;
    tx.commit()
        .await
        .map_err(|_| err_response(StatusCode::INTERNAL_SERVER_ERROR, "task store failure"))?;
    Ok(StatusCode::CREATED.into_response())
}

#[allow(clippy::result_large_err)]
fn parse_dep(raw: &str) -> Result<PersistDeploymentId, Response> {
    PersistDeploymentId::new(raw.to_string())
        .map_err(|e| err_response(StatusCode::BAD_REQUEST, &e.to_string()))
}

#[allow(clippy::result_large_err)]
fn parse_task_id(raw: &str) -> Result<Uuid, Response> {
    Uuid::parse_str(raw)
        .map_err(|_| err_response(StatusCode::BAD_REQUEST, "task id must be a UUID"))
}

// ---- Task-local variables (HT10) ------------------------------------------------

async fn get_variables(
    State(service): State<Arc<TaskService>>,
    Path((deployment, task_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let principal = authenticate(State(service.clone()), headers).await?;
    let dep = parse_dep(&deployment)?;
    let id = parse_task_id(&task_id)?;
    service.get_authorized(&dep, id, &principal).await?;
    let store = PgHumanTaskStore::new(service.pool.clone());
    let vars = store
        .local_variables(&dep, id)
        .await
        .map_err(|e| store_err(&e))?;
    Ok(Json(json!({ "variables": vars })).into_response())
}

async fn set_variables(
    State(service): State<Arc<TaskService>>,
    Path((deployment, task_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<VariablesBody>,
) -> Result<Response, Response> {
    let principal = authenticate(State(service.clone()), headers).await?;
    let dep = parse_dep(&deployment)?;
    let id = parse_task_id(&task_id)?;
    let task = service.get_authorized(&dep, id, &principal).await?;
    let is_processor = task.assignee.as_deref() == Some(principal.user_id.as_str());
    if !is_processor && (task.status != TASK_OPEN || !service.eligible(&task, &principal).await) {
        return Err(err_response(
            StatusCode::FORBIDDEN,
            "only the current assignee (or an eligible candidate on an open task) may write task variables",
        ));
    }
    if !body.variables.is_object() {
        return Err(err_response(
            StatusCode::BAD_REQUEST,
            "variables must be a JSON object",
        ));
    }
    let mut tx = begin_deployment_tx(&service.pool, &dep)
        .await
        .map_err(|e| store_err(&e))?;
    PgHumanTaskStore::set_local_variables_in(&mut tx, &dep, id, &body.variables)
        .await
        .map_err(|e| store_err(&e))?;
    tx.commit()
        .await
        .map_err(|_| err_response(StatusCode::INTERNAL_SERVER_ERROR, "task store failure"))?;
    Ok(Json(json!({ "variables": body.variables })).into_response())
}

/// The task sub-router, mounted by [`crate::server::serve`] when the engine pool exists.
/// `gate` is derived from the admin gate — same credentials, per-task authorization.
pub(crate) fn task_router(
    pool: sqlx::PgPool,
    engine: Option<sutra_channels::EngineHandle>,
    gate: TaskGate,
    audit: Option<sutra_channels::AuditSpoolSender>,
) -> Router {
    let service = Arc::new(TaskService {
        pool,
        engine,
        gate,
        idp: identity_provider(),
        audit,
    });
    Router::new()
        .route("/deployments/{deployment}/tasks", get(list_tasks))
        .route("/deployments/{deployment}/tasks/{task_id}", get(get_task))
        .route(
            "/deployments/{deployment}/tasks/{task_id}/claim",
            post(claim_task),
        )
        .route(
            "/deployments/{deployment}/tasks/{task_id}/unclaim",
            post(unclaim_task),
        )
        .route(
            "/deployments/{deployment}/tasks/{task_id}/assign",
            post(assign_task),
        )
        .route(
            "/deployments/{deployment}/tasks/{task_id}/delegate",
            post(delegate_task),
        )
        .route(
            "/deployments/{deployment}/tasks/{task_id}/resolve",
            post(resolve_task),
        )
        .route(
            "/deployments/{deployment}/tasks/{task_id}/complete",
            post(complete_task),
        )
        .route(
            "/deployments/{deployment}/tasks/{task_id}/history",
            get(task_history),
        )
        .route(
            "/deployments/{deployment}/tasks/{task_id}/comments",
            get(list_comments).post(add_comment),
        )
        .route(
            "/deployments/{deployment}/tasks/{task_id}/identity-links",
            get(list_links).post(add_link),
        )
        .route(
            "/deployments/{deployment}/tasks/{task_id}/variables",
            get(get_variables).put(set_variables),
        )
        .with_state(service)
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::OffsetDateTime;

    fn service(gate: TaskGate) -> TaskService {
        TaskService {
            // Lazy pool: none of these tests reach the database — the authz helpers
            // under test read only the task row + the principal.
            pool: sqlx::PgPool::connect_lazy("postgres://127.0.0.1:1/none").expect("lazy pool"),
            engine: None,
            gate,
            idp: Arc::new(ClaimsIdentityProvider),
            audit: None,
        }
    }

    fn principal(user: &str, groups: &[&str], tenant: Option<&str>) -> TaskPrincipal {
        TaskPrincipal {
            user_id: user.to_string(),
            display_name: None,
            groups: groups.iter().map(|s| s.to_string()).collect(),
            tenant_id: tenant.map(str::to_string),
        }
    }

    fn row(tenant: &str, assignee: Option<&str>, users: &[&str], groups: &[&str]) -> HumanTaskRow {
        HumanTaskRow {
            task_id: Uuid::new_v4(),
            deployment: PersistDeploymentId::new("dep-000000000000000000000001".to_string())
                .expect("dep id"),
            tenant_id: tenant.to_string(),
            instance_id: Uuid::new_v4(),
            process_id: "proc".to_string(),
            process_version: "1".to_string(),
            node_id: "Review".to_string(),
            activity_instance_id: "act-1".to_string(),
            name: "Review".to_string(),
            status: TASK_OPEN.to_string(),
            assignee: assignee.map(str::to_string),
            owner: None,
            candidate_users: users.iter().map(|s| s.to_string()).collect(),
            candidate_groups: groups.iter().map(|s| s.to_string()).collect(),
            priority: 50,
            due_date: None,
            follow_up_date: None,
            version: 1,
            created_at: OffsetDateTime::now_utc(),
            claimed_at: None,
            assigned_at: None,
            completed_at: None,
            cancelled_at: None,
            cancel_reason: None,
        }
    }

    // ---- ClaimsIdentityProvider -------------------------------------------------

    #[tokio::test]
    async fn claims_provider_maps_sub_groups_tenant_display() {
        let claims = json!({
            "sub": "alice",
            "name": "Alice A",
            "groups": ["finance", "ops"],
            "tenant_id": "acme",
        });
        let p = ClaimsIdentityProvider
            .principal(&claims)
            .await
            .expect("principal");
        assert_eq!(p.user_id, "alice");
        assert_eq!(p.display_name.as_deref(), Some("Alice A"));
        assert_eq!(p.groups, vec!["finance".to_string(), "ops".to_string()]);
        assert_eq!(p.tenant_id.as_deref(), Some("acme"));
    }

    #[tokio::test]
    async fn claims_provider_accepts_space_delimited_groups_and_tenant_aliases() {
        let claims = json!({"sub": "bob", "groups": "a b", "org_id": "globex"});
        let p = ClaimsIdentityProvider
            .principal(&claims)
            .await
            .expect("principal");
        assert_eq!(p.groups, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(p.tenant_id.as_deref(), Some("globex"));
    }

    #[tokio::test]
    async fn claims_provider_rejects_a_token_without_sub() {
        let claims = json!({"groups": ["x"]});
        assert!(ClaimsIdentityProvider.principal(&claims).await.is_err());
    }

    // ---- TaskGate ----------------------------------------------------------------

    #[tokio::test]
    async fn devopen_gate_yields_the_dev_principal() {
        let svc = service(TaskGate::DevOpen);
        let p = svc
            .gate
            .principal(&HeaderMap::new())
            .await
            .expect("dev principal");
        assert_eq!(p.user_id, "dev");
        assert_eq!(p.tenant_id, None);
    }

    #[tokio::test]
    async fn unconfigured_gate_fails_closed_503() {
        let svc = service(TaskGate::Unconfigured);
        let err = svc.gate.principal(&HeaderMap::new()).await.unwrap_err();
        assert_eq!(err.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn apikey_gate_is_rejected_no_caller_identity() {
        let svc = service(TaskGate::ApiKey);
        let err = svc.gate.principal(&HeaderMap::new()).await.unwrap_err();
        assert_eq!(err.status(), StatusCode::FORBIDDEN);
    }

    // ---- Tenant isolation (HT11) -------------------------------------------------

    #[tokio::test]
    async fn tenant_matches_rules() {
        // A non-DevOpen gate: reuse ApiKey — tenant_matches only checks the discriminant.
        let svc = service(TaskGate::ApiKey);
        let acme = row("acme", None, &[], &[]);
        let globex = row("globex", None, &[], &[]);
        let empty = row("", None, &[], &[]);

        // Tenant-bearing principal sees only its own tenant.
        assert!(svc.tenant_matches(&acme, &principal("u", &[], Some("acme"))));
        assert!(!svc.tenant_matches(&globex, &principal("u", &[], Some("acme"))));
        // No tenant context → only the empty-tenant task (deny-by-default).
        assert!(!svc.tenant_matches(&acme, &principal("u", &[], None)));
        assert!(svc.tenant_matches(&empty, &principal("u", &[], None)));
        // DevOpen's synthetic principal is unrestricted.
        let dev = service(TaskGate::DevOpen);
        assert!(dev.tenant_matches(&globex, &principal("dev", &[], None)));
    }

    // ---- Candidate eligibility (HT02/HT03) ----------------------------------------

    #[tokio::test]
    async fn eligible_named_user_and_group_member_only() {
        let svc = service(TaskGate::ApiKey);
        let t = row("acme", None, &["carol"], &["finance"]);
        assert!(svc.eligible(&t, &principal("carol", &[], None)).await);
        assert!(
            svc.eligible(&t, &principal("dave", &["finance"], None))
                .await
        );
        assert!(!svc.eligible(&t, &principal("erin", &["legal"], None)).await);
        assert!(!svc.eligible(&t, &principal("frank", &[], None)).await);
    }

    // ---- Assignee gate (HT05/HT09) -------------------------------------------------

    #[test]
    fn require_assignee_rejects_non_assignee() {
        let t = row("acme", Some("carol"), &[], &[]);
        let ok = require_assignee(&t, &principal("carol", &[], None));
        assert!(ok.is_ok());
        let err = require_assignee(&t, &principal("dave", &[], None)).unwrap_err();
        assert_eq!(err.status(), StatusCode::FORBIDDEN);
    }

    // ---- SF03-E audit projection vocabulary ----------------------------------------

    #[test]
    fn every_op_maps_to_a_task_event_type() {
        assert_eq!(
            event_type_for(&TaskOp::Claim {
                assignee: "a".into()
            }),
            "TASK_CLAIMED"
        );
        assert_eq!(event_type_for(&TaskOp::Unclaim), "TASK_UNCLAIMED");
        assert_eq!(
            event_type_for(&TaskOp::Assign {
                assignee: "a".into(),
                owner: None
            }),
            "TASK_ASSIGNED"
        );
        assert_eq!(
            event_type_for(&TaskOp::Delegate {
                assignee: "a".into()
            }),
            "TASK_DELEGATED"
        );
        assert_eq!(event_type_for(&TaskOp::Resolve), "TASK_RESOLVED");
        assert_eq!(
            event_type_for(&TaskOp::Complete { actor: None }),
            "TASK_COMPLETED"
        );
        assert_eq!(
            event_type_for(&TaskOp::Cancel {
                reason: "X".into(),
                actor: None
            }),
            "TASK_CANCELLED"
        );
    }

    #[test]
    fn op_detail_distinguishes_transfer_from_assign() {
        let assign = op_detail(&TaskOp::Assign {
            assignee: "bob".into(),
            owner: None,
        });
        assert_eq!(assign["op"], "assign");
        let transfer = op_detail(&TaskOp::Assign {
            assignee: "bob".into(),
            owner: Some("ann".into()),
        });
        assert_eq!(transfer["op"], "transfer");
        assert_eq!(transfer["owner"], "ann");
    }
}

//! `human_task` store tests (SF03-A): the ADR §3 state machine, optimistic-concurrency
//! version guard, deployment isolation, history rows, and the step sweeps that cancel open
//! tasks on terminate/boundary. Runs against a real postgres:16 container via `fixture`.

use sutra_persistence::scope::begin_deployment_tx;
use sutra_persistence::stores::{
    NewHumanTask, PgHumanTaskStore, TaskOp, TaskTransition, TASK_ASSIGNED, TASK_CANCELLED,
    TASK_COMPLETED, TASK_OPEN,
};
use sutra_persistence::DeploymentId;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::fixture::{dep_a, dep_b, fresh_pool, now_micros};

fn new_task(instance_id: Uuid) -> NewHumanTask {
    NewHumanTask {
        instance_id,
        process_id: "p1".into(),
        process_version: "1".into(),
        node_id: "Review".into(),
        activity_instance_id: format!("{instance_id}:1"),
        name: "Review".into(),
        assignee: None,
        candidate_users: vec!["ann".into(), "bob".into()],
        candidate_groups: vec![],
        priority: 50,
        due_date: None,
        follow_up_date: None,
        tenant_id: "t1".into(),
    }
}

async fn create(pool: &sqlx::PgPool, dep: &DeploymentId, task: &NewHumanTask) -> Uuid {
    let mut tx = begin_deployment_tx(pool, dep).await.unwrap();
    let id = PgHumanTaskStore::create_in(&mut tx, dep, task)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    id
}

async fn transition(
    pool: &sqlx::PgPool,
    dep: &DeploymentId,
    task_id: Uuid,
    version: Option<i32>,
    op: &TaskOp,
) -> Option<TaskTransition> {
    let mut tx = begin_deployment_tx(pool, dep).await.unwrap();
    let out = PgHumanTaskStore::transition_in(&mut tx, dep, task_id, version, op)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    out
}

#[tokio::test]
async fn create_get_and_list_round_trip() {
    let pool = fresh_pool().await;
    let dep = dep_a();
    let instance = Uuid::new_v4();
    let mut task = new_task(instance);
    task.assignee = Some("ann".into());
    let id = create(&pool, &dep, &task).await;

    let store = PgHumanTaskStore::new(pool.clone());
    let row = store.get(&dep, id).await.unwrap().unwrap();
    assert_eq!(row.task_id, id);
    assert_eq!(row.status, TASK_ASSIGNED, "assignee at create ⇒ ASSIGNED");
    assert_eq!(row.assignee.as_deref(), Some("ann"));
    assert_eq!(row.candidate_users, vec!["ann", "bob"]);
    assert_eq!(row.priority, 50);
    assert_eq!(row.version, 1);
    assert_eq!(row.instance_id, instance);
    assert_eq!(row.activity_instance_id, format!("{instance}:1"));

    let listed = store.list_for_instance(&dep, instance).await.unwrap();
    assert_eq!(listed.len(), 1);
}

#[tokio::test]
async fn open_task_claim_unclaim_assign_delegate_resolve() {
    let pool = fresh_pool().await;
    let dep = dep_a();
    let instance = Uuid::new_v4();
    let id = create(&pool, &dep, &new_task(instance)).await;
    let store = PgHumanTaskStore::new(pool.clone());

    // OPEN → claim by ann.
    let t = transition(
        &pool,
        &dep,
        id,
        Some(1),
        &TaskOp::Claim {
            assignee: "ann".into(),
        },
    )
    .await
    .expect("claim an OPEN task");
    assert_eq!(t.from_status, TASK_OPEN);
    assert_eq!(t.task.status, TASK_ASSIGNED);
    assert_eq!(t.task.version, 2);
    assert!(t.task.claimed_at.is_some());

    // Stale version loses.
    assert!(
        transition(&pool, &dep, id, Some(1), &TaskOp::Complete { actor: None },)
            .await
            .is_none()
    );

    // Delegate ann → bob (owner=ann).
    let t = transition(
        &pool,
        &dep,
        id,
        Some(2),
        &TaskOp::Delegate {
            assignee: "bob".into(),
        },
    )
    .await
    .expect("delegate");
    assert_eq!(t.task.assignee.as_deref(), Some("bob"));
    assert_eq!(t.task.owner.as_deref(), Some("ann"));

    // While delegated, claim is refused and resolve returns to owner.
    assert!(transition(
        &pool,
        &dep,
        id,
        Some(3),
        &TaskOp::Claim {
            assignee: "carol".into()
        },
    )
    .await
    .is_none());
    let t = transition(&pool, &dep, id, Some(3), &TaskOp::Resolve)
        .await
        .expect("resolve");
    assert_eq!(t.task.assignee.as_deref(), Some("ann"));
    assert!(t.task.owner.is_none());

    // Transfer: assign to dave with owner=ann (原处理人权限撤销 bookkeeping).
    let t = transition(
        &pool,
        &dep,
        id,
        Some(4),
        &TaskOp::Assign {
            assignee: "dave".into(),
            owner: Some("ann".into()),
        },
    )
    .await
    .expect("assign");
    assert_eq!(t.task.assignee.as_deref(), Some("dave"));
    assert_eq!(t.task.owner.as_deref(), Some("ann"));

    // Unclaim only applies to an un-delegated ASSIGNED row — owner set ⇒ refused.
    assert!(transition(&pool, &dep, id, Some(5), &TaskOp::Unclaim)
        .await
        .is_none());

    // Complete from ASSIGNED.
    let t = transition(
        &pool,
        &dep,
        id,
        Some(5),
        &TaskOp::Complete {
            actor: Some("dave".into()),
        },
    )
    .await
    .expect("complete");
    assert_eq!(t.task.status, TASK_COMPLETED);
    assert!(t.task.completed_at.is_some());

    // Terminal: every op now refuses.
    for op in [
        TaskOp::Claim {
            assignee: "x".into(),
        },
        TaskOp::Unclaim,
        TaskOp::Resolve,
        TaskOp::Complete { actor: None },
        TaskOp::Cancel {
            reason: "X".into(),
            actor: None,
        },
    ] {
        assert!(transition(&pool, &dep, id, None, &op).await.is_none());
    }
    let _ = store;
}

#[tokio::test]
async fn cancel_records_reason_and_sweeps_by_instance_and_node() {
    let pool = fresh_pool().await;
    let dep = dep_a();
    let instance = Uuid::new_v4();
    let other_instance = Uuid::new_v4();

    let t1 = create(&pool, &dep, &new_task(instance)).await;
    let mut t2task = new_task(instance);
    t2task.node_id = "Approve".into();
    t2task.activity_instance_id = format!("{instance}:2");
    let t2 = create(&pool, &dep, &t2task).await;
    let t3 = create(&pool, &dep, &new_task(other_instance)).await;

    // Node-scoped sweep with an activity fence: only the matching activation cancels.
    let mut tx = begin_deployment_tx(&pool, &dep).await.unwrap();
    let n = PgHumanTaskStore::cancel_open_for_node_in(
        &mut tx,
        &dep,
        instance,
        "Review",
        Some(&format!("{instance}:WRONG")),
        "TIMER_BOUNDARY",
    )
    .await
    .unwrap();
    assert_eq!(n, 0, "stale activity_instance_id must not cancel");
    let n = PgHumanTaskStore::cancel_open_for_node_in(
        &mut tx,
        &dep,
        instance,
        "Review",
        Some(&format!("{instance}:1")),
        "TIMER_BOUNDARY",
    )
    .await
    .unwrap();
    assert_eq!(n, 1);
    tx.commit().await.unwrap();

    let store = PgHumanTaskStore::new(pool.clone());
    let row = store.get(&dep, t1).await.unwrap().unwrap();
    assert_eq!(row.status, TASK_CANCELLED);
    assert_eq!(row.cancel_reason.as_deref(), Some("TIMER_BOUNDARY"));
    assert!(row.cancelled_at.is_some());

    // Instance sweep cancels t2 but not the other instance's task.
    let mut tx = begin_deployment_tx(&pool, &dep).await.unwrap();
    let n = PgHumanTaskStore::cancel_open_for_instance_in(
        &mut tx,
        &dep,
        instance,
        "INSTANCE_TERMINATED",
    )
    .await
    .unwrap();
    assert_eq!(n, 1);
    tx.commit().await.unwrap();
    assert_eq!(
        store.get(&dep, t2).await.unwrap().unwrap().status,
        TASK_CANCELLED
    );
    assert_eq!(
        store.get(&dep, t3).await.unwrap().unwrap().status,
        TASK_OPEN
    );
}

#[tokio::test]
async fn history_rows_record_every_transition() {
    let pool = fresh_pool().await;
    let dep = dep_a();
    let instance = Uuid::new_v4();
    let id = create(&pool, &dep, &new_task(instance)).await;

    transition(
        &pool,
        &dep,
        id,
        None,
        &TaskOp::Claim {
            assignee: "ann".into(),
        },
    )
    .await
    .unwrap();
    transition(
        &pool,
        &dep,
        id,
        None,
        &TaskOp::Complete {
            actor: Some("ann".into()),
        },
    )
    .await
    .unwrap();

    let mut tx = begin_deployment_tx(&pool, &dep).await.unwrap();
    let rows: Vec<(Option<String>, Option<String>, String, i32)> = sqlx::query_as(
        "SELECT from_status, actor, to_status, seq FROM human_task_history \
         WHERE deployment_id = $1 AND task_id = $2 ORDER BY seq",
    )
    .bind(dep.as_str())
    .bind(id)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    // create (NULL→OPEN) + claim (OPEN→ASSIGNED) + complete (ASSIGNED→COMPLETED).
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert_eq!(rows[0].2, TASK_OPEN);
    assert_eq!(rows[1].0.as_deref(), Some(TASK_OPEN));
    assert_eq!(rows[1].2, TASK_ASSIGNED);
    assert_eq!(rows[2].0.as_deref(), Some(TASK_ASSIGNED));
    assert_eq!(rows[2].2, TASK_COMPLETED);
    assert_eq!(rows[2].3, 3);
}

#[tokio::test]
async fn deployments_are_isolated() {
    let pool = fresh_pool().await;
    let instance = Uuid::new_v4();
    let id = create(&pool, &dep_a(), &new_task(instance)).await;

    let store = PgHumanTaskStore::new(pool.clone());
    assert!(store.get(&dep_b(), id).await.unwrap().is_none());
    assert!(store
        .list_for_instance(&dep_b(), instance)
        .await
        .unwrap()
        .is_empty());
    // A transition under the wrong deployment sees no row.
    assert!(
        transition(&pool, &dep_b(), id, None, &TaskOp::Complete { actor: None },)
            .await
            .is_none()
    );
}

#[tokio::test]
async fn duplicate_activity_instance_key_is_rejected() {
    let pool = fresh_pool().await;
    let dep = dep_a();
    let instance = Uuid::new_v4();
    create(&pool, &dep, &new_task(instance)).await;

    // Same instance + same activity_instance_id (a replayed park) must fail closed.
    let mut tx = begin_deployment_tx(&pool, &dep).await.unwrap();
    let err = PgHumanTaskStore::create_in(&mut tx, &dep, &new_task(instance))
        .await
        .unwrap_err();
    tx.rollback().await.unwrap();
    let msg = format!("{err}");
    assert!(
        msg.contains("human_task") || msg.contains("duplicate") || msg.contains("unique"),
        "unexpected error: {msg}"
    );
}

#[tokio::test]
async fn due_and_follow_up_dates_round_trip() {
    let pool = fresh_pool().await;
    let dep = dep_a();
    let instance = Uuid::new_v4();
    let mut task = new_task(instance);
    task.due_date = Some(now_micros());
    task.follow_up_date = Some(OffsetDateTime::UNIX_EPOCH + time::Duration::days(7));
    let id = create(&pool, &dep, &task).await;

    let store = PgHumanTaskStore::new(pool.clone());
    let row = store.get(&dep, id).await.unwrap().unwrap();
    assert_eq!(row.due_date, task.due_date);
    assert_eq!(row.follow_up_date, task.follow_up_date);
}

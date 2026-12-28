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

#[ignore = "docker"]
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

#[ignore = "docker"]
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

#[ignore = "docker"]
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
    assert!(n.is_empty(), "stale activity_instance_id must not cancel");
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
    assert_eq!(n.len(), 1);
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
    assert_eq!(n.len(), 1);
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

#[ignore = "docker"]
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

#[ignore = "docker"]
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

#[ignore = "docker"]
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

#[ignore = "docker"]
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

// ===== SF03-B: query surface — list_page/count_page, comments, identity links =====

use sutra_persistence::stores::HumanTaskFilter;

fn filter() -> HumanTaskFilter {
    HumanTaskFilter::default()
}

#[ignore = "docker"]
#[tokio::test]
async fn list_page_filters_by_status_tenant_node_instance_and_name() {
    let pool = fresh_pool().await;
    let dep = dep_a();
    let store = PgHumanTaskStore::new(pool.clone());
    let instance = Uuid::new_v4();

    // Two OPEN tasks on the same instance (different nodes), one ASSIGNED, one other tenant.
    let mut t1 = new_task(instance);
    t1.node_id = "Alpha".into();
    t1.name = "Alpha review".into();
    let id1 = create(&pool, &dep, &t1).await;
    let mut t2 = new_task(instance);
    t2.activity_instance_id = format!("{instance}:2");
    t2.node_id = "Beta".into();
    t2.name = "Beta sign-off".into();
    t2.assignee = Some("ann".into());
    let id2 = create(&pool, &dep, &t2).await;
    let mut t3 = new_task(Uuid::new_v4());
    t3.node_id = "Alpha".into();
    t3.name = "Alpha review".into();
    t3.tenant_id = "t2".into();
    create(&pool, &dep, &t3).await;

    // Status split: OPEN vs ASSIGNED.
    let open = store
        .list_page(
            &dep,
            &HumanTaskFilter {
                statuses: vec![TASK_OPEN.into()],
                ..filter()
            },
            50,
            0,
        )
        .await
        .unwrap();
    assert!(open.iter().any(|t| t.task_id == id1));
    assert!(!open.iter().any(|t| t.task_id == id2));

    // Tenant scope: t2's task is invisible under the default (no) tenant filter? — the
    // filter's tenant_id is Option; the API always sets it. t1/t2 carry tenant "t1".
    let t1only = store
        .list_page(
            &dep,
            &HumanTaskFilter {
                tenant_id: Some("t1".into()),
                ..filter()
            },
            50,
            0,
        )
        .await
        .unwrap();
    assert!(t1only.iter().all(|t| t.tenant_id == "t1"));
    assert_eq!(t1only.len(), 2);

    // Node + instance + name filters compose.
    let page = store
        .list_page(
            &dep,
            &HumanTaskFilter {
                tenant_id: Some("t1".into()),
                node_id: Some("Alpha".into()),
                instance_id: Some(instance),
                name_contains: Some("alpha".into()),
                ..filter()
            },
            50,
            0,
        )
        .await
        .unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].task_id, id1);

    // involved_user = assignee OR owner; candidate_user = unassigned + candidate match.
    let involved = store
        .list_page(
            &dep,
            &HumanTaskFilter {
                tenant_id: Some("t1".into()),
                involved_user: Some("ann".into()),
                ..filter()
            },
            50,
            0,
        )
        .await
        .unwrap();
    assert_eq!(involved.len(), 1);
    assert_eq!(involved[0].task_id, id2);

    let cand = store
        .list_page(
            &dep,
            &HumanTaskFilter {
                tenant_id: Some("t1".into()),
                candidate_user: Some("bob".into()),
                ..filter()
            },
            50,
            0,
        )
        .await
        .unwrap();
    // id1 is OPEN/unassigned with bob a candidate_user; id2 is assigned → excluded.
    assert_eq!(cand.len(), 1);
    assert_eq!(cand[0].task_id, id1);

    // count_page agrees with list_page.
    let total = store
        .count_page(
            &dep,
            &HumanTaskFilter {
                tenant_id: Some("t1".into()),
                ..filter()
            },
        )
        .await
        .unwrap();
    assert_eq!(total, 2);
}

#[ignore = "docker"]
#[tokio::test]
async fn list_page_paginates_newest_first() {
    let pool = fresh_pool().await;
    let dep = dep_a();
    let store = PgHumanTaskStore::new(pool.clone());
    let instance = Uuid::new_v4();
    for i in 0..3 {
        let mut t = new_task(instance);
        t.activity_instance_id = format!("{instance}:{}", i + 10);
        t.name = format!("Task {i}");
        create(&pool, &dep, &t).await;
    }
    let page1 = store.list_page(&dep, &filter(), 2, 0).await.unwrap();
    let page2 = store.list_page(&dep, &filter(), 2, 2).await.unwrap();
    assert_eq!(page1.len(), 2);
    assert_eq!(page2.len(), 1);
    // Newest first, no overlap across pages.
    let ids: std::collections::BTreeSet<_> = page1
        .iter()
        .chain(page2.iter())
        .map(|t| t.task_id)
        .collect();
    assert_eq!(ids.len(), 3);
    assert!(page1[0].created_at >= page1[1].created_at);
}

#[ignore = "docker"]
#[tokio::test]
async fn comments_and_identity_links_round_trip_in_order() {
    let pool = fresh_pool().await;
    let dep = dep_a();
    let store = PgHumanTaskStore::new(pool.clone());
    let task_id = create(&pool, &dep, &new_task(Uuid::new_v4())).await;

    {
        let mut conn = pool.acquire().await.unwrap();
        assert_eq!(
            PgHumanTaskStore::add_comment_in(&mut conn, &dep, task_id, "ann", "first")
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            PgHumanTaskStore::add_comment_in(&mut conn, &dep, task_id, "bob", "second")
                .await
                .unwrap(),
            2
        );
        assert_eq!(
            PgHumanTaskStore::add_identity_link_in(&mut conn, &dep, task_id, "USER", "carol")
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            PgHumanTaskStore::add_identity_link_in(&mut conn, &dep, task_id, "GROUP", "finance")
                .await
                .unwrap(),
            2
        );
    }

    let comments = store.comments(&dep, task_id).await.unwrap();
    assert_eq!(comments.len(), 2);
    assert_eq!(comments[0].author, "ann");
    assert_eq!(comments[0].body, "first");
    assert_eq!(comments[1].seq, 2);

    let links = store.identity_links(&dep, task_id).await.unwrap();
    assert_eq!(links.len(), 2);
    assert_eq!(links[0].kind, "USER");
    assert_eq!(links[0].value, "carol");
    assert_eq!(links[1].kind, "GROUP");

    // A comment on a missing task fails closed.
    let mut conn = pool.acquire().await.unwrap();
    assert!(
        PgHumanTaskStore::add_comment_in(&mut conn, &dep, Uuid::new_v4(), "x", "y")
            .await
            .is_err()
    );
}

#[ignore = "docker"]
#[tokio::test]
async fn local_variables_round_trip_and_terminal_write_fails() {
    let pool = fresh_pool().await;
    let dep = dep_a();
    let store = PgHumanTaskStore::new(pool.clone());
    let task_id = create(&pool, &dep, &new_task(Uuid::new_v4())).await;

    // Empty object initially.
    assert_eq!(
        store.local_variables(&dep, task_id).await.unwrap(),
        serde_json::json!({})
    );

    // Write while OPEN.
    {
        let mut conn = pool.acquire().await.unwrap();
        PgHumanTaskStore::set_local_variables_in(
            &mut conn,
            &dep,
            task_id,
            &serde_json::json!({"reviewerNote": "check twice", "round": 2}),
        )
        .await
        .unwrap();
    }
    assert_eq!(
        store.local_variables(&dep, task_id).await.unwrap(),
        serde_json::json!({"reviewerNote": "check twice", "round": 2})
    );

    // Complete the task, then a write must fail closed (terminal).
    transition(
        &pool,
        &dep,
        task_id,
        None,
        &TaskOp::Complete { actor: None },
    )
    .await;
    let mut conn = pool.acquire().await.unwrap();
    assert!(PgHumanTaskStore::set_local_variables_in(
        &mut conn,
        &dep,
        task_id,
        &serde_json::json!({"x": 1})
    )
    .await
    .is_err());
}

#[ignore = "docker"]
#[tokio::test]
async fn task_event_seq_allocates_from_the_task_band_monotonically() {
    let pool = fresh_pool().await;
    let dep = dep_a();
    let instance = Uuid::new_v4();
    let store = PgHumanTaskStore::new(pool.clone());

    let first = store
        .allocate_task_event_seqs(&dep, instance, 3)
        .await
        .unwrap();
    assert_eq!(first.len(), 3);
    assert!(first.windows(2).all(|w| w[1] == w[0] + 1));
    assert_eq!(first[0], sutra_persistence::stores::TASK_EVENT_SEQ_BASE);

    // A second allocation continues the counter — no reuse, no gap inside a batch.
    let second = store
        .allocate_task_event_seqs(&dep, instance, 1)
        .await
        .unwrap();
    assert_eq!(second[0], first[2] + 1);

    // A different instance gets its own counter at the band base.
    let other = store
        .allocate_task_event_seqs(&dep, Uuid::new_v4(), 1)
        .await
        .unwrap();
    assert_eq!(other[0], sutra_persistence::stores::TASK_EVENT_SEQ_BASE);

    // Deployment isolation: dep_b cannot see or collide with dep_a's counter.
    let dep_b_store = PgHumanTaskStore::new(pool.clone());
    let cross = dep_b_store
        .allocate_task_event_seqs(&dep_b(), instance, 1)
        .await
        .unwrap();
    assert_eq!(cross[0], sutra_persistence::stores::TASK_EVENT_SEQ_BASE);
}

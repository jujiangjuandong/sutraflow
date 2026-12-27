//! SF04-B: multi-instance userTask — per-iteration park, identity and resume.
//!
//! A `<bpmn:userTask>` wrapped in `multiInstanceLoopCharacteristics` fans out one
//! activity instance per iteration: each parks its own wait binding
//! (`wait_activity[node]` carries every iteration's `activity_instance_id`) and its
//! own managed-task row. A resume that names ONE iteration's activity completes
//! only that iteration — sequential MI then starts the next, parallel MI leaves
//! the siblings parked — until every iteration is done and the MI node leaves.

use std::collections::BTreeMap;

use crate::common::*;
use sutra_executor::{
    DeploymentId, MiRecord, StatefulExecResult, TaskRegistry, TokenExecutor, Variables,
};

fn dep() -> DeploymentId {
    DeploymentId::of("dep-000000000000000000000072").expect("valid deployment id")
}

fn mi_bpmn(sequential: &str, cardinality: &str) -> String {
    format!(
        r#"<?xml version="1.0"?>
        <bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL"
                          xmlns:q="urn:sutra:q:1.0">
          <bpmn:process id="p1">
            <bpmn:startEvent id="S"/>
            <bpmn:userTask id="MIUser" name="MI review">
              <bpmn:extensionElements>
                <q:task candidateUsers="ann,alice"/>
              </bpmn:extensionElements>
              <bpmn:multiInstanceLoopCharacteristics isSequential="{sequential}">
                <bpmn:loopCardinality>{cardinality}</bpmn:loopCardinality>
              </bpmn:multiInstanceLoopCharacteristics>
            </bpmn:userTask>
            <bpmn:endEvent id="E"/>
            <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="MIUser"/>
            <bpmn:sequenceFlow id="f2" sourceRef="MIUser" targetRef="E"/>
          </bpmn:process>
        </bpmn:definitions>"#
    )
}

/// Everything a resume needs, flattened from the Suspended variant.
#[derive(Debug)]
struct Parked {
    waiting: Vec<String>,
    completed: Vec<String>,
    variables: Variables,
    wait_activity: BTreeMap<String, Vec<String>>,
    mi_records: BTreeMap<String, MiRecord>,
    pending_tasks: Vec<sutra_executor::PendingTask>,
    activation_seq: u64,
}

fn parked(result: StatefulExecResult) -> Parked {
    match result {
        StatefulExecResult::Suspended {
            waiting_nodes,
            completed_nodes,
            variables,
            wait_activity,
            mi_records,
            pending_tasks,
            activation_seq,
            ..
        } => Parked {
            waiting: waiting_nodes,
            completed: completed_nodes,
            variables,
            wait_activity,
            mi_records,
            pending_tasks,
            activation_seq,
        },
        StatefulExecResult::Completed { .. } => panic!("expected a park, got completion"),
    }
}

fn executor() -> TokenExecutor {
    TokenExecutor::builder(TaskRegistry::new())
        .with_feel()
        .build()
}

async fn start(executor: &TokenExecutor, bpmn: &str) -> Parked {
    parked(
        executor
            .execute_stateful_from(&proc(bpmn, "p1"), vars(&[]), dep(), BTreeMap::new(), None)
            .await
            .expect("first pass runs"),
    )
}

#[allow(clippy::too_many_arguments)]
async fn resume_iter(
    executor: &TokenExecutor,
    bpmn: &str,
    at: &Parked,
    node: &str,
    aii: Option<&str>,
) -> StatefulExecResult {
    executor
        .resume(
            &proc(bpmn, "p1"),
            "inst-1",
            &at.completed,
            at.variables.clone(),
            node,
            &Variables::new(),
            dep(),
            BTreeMap::new(),
            None,
            &at.waiting,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            at.activation_seq,
            &at.wait_activity,
            &at.mi_records,
            aii,
        )
        .await
        .expect("resume runs")
}

#[tokio::test]
async fn parallel_mi_user_task_parks_every_iteration_under_its_own_activity() {
    let bpmn = mi_bpmn("false", "2");
    let at = start(&executor(), &bpmn).await;
    assert_eq!(at.waiting, vec!["MIUser".to_string()]);
    let bound = at.wait_activity.get("MIUser").expect("wait binding");
    assert_eq!(bound.len(), 2, "two iterations parked: {bound:?}");
    assert_ne!(bound[0], bound[1], "each iteration has its own aii");
    let rec = at.mi_records.get("MIUser").expect("mi record");
    assert!(!rec.sequential);
    assert_eq!(rec.total, 2);
    assert_eq!(rec.iterations.len(), 2);
    assert!(rec.iterations.iter().all(|it| it.activity_instance_id
        == *bound
            .iter()
            .find(|a| **a == it.activity_instance_id)
            .unwrap_or(&String::new())));
    // One managed-task row per iteration, each fenced to its own aii.
    assert_eq!(at.pending_tasks.len(), 2);
    assert_ne!(
        at.pending_tasks[0].activity_instance_id,
        at.pending_tasks[1].activity_instance_id
    );
}

#[tokio::test]
async fn parallel_mi_completes_only_when_every_iteration_is_done() {
    let bpmn = mi_bpmn("false", "2");
    let exec = executor();
    let at = start(&exec, &bpmn).await;
    let aii0 = at.wait_activity["MIUser"][0].clone();
    let aii1 = at.wait_activity["MIUser"][1].clone();

    // Completing iteration 0 leaves iteration 1 parked.
    let mid = parked(resume_iter(&exec, &bpmn, &at, "MIUser", Some(&aii0)).await);
    assert_eq!(mid.waiting, vec!["MIUser".to_string()]);
    assert_eq!(mid.wait_activity["MIUser"], vec![aii1.clone()]);
    assert!(mid.mi_records["MIUser"].iterations.iter().any(|it| it.done));
    assert_eq!(mid.mi_records["MIUser"].completed, 1);

    // Completing iteration 1 finishes the MI — the node leaves to End.
    let done = resume_iter(&exec, &bpmn, &mid, "MIUser", Some(&aii1)).await;
    match done {
        StatefulExecResult::Completed { visited_nodes, .. } => {
            assert!(visited_nodes.contains("E"));
        }
        other => panic!("expected completion after the last iteration, got {other:?}"),
    }
}

#[tokio::test]
async fn sequential_mi_starts_the_next_iteration_only_after_the_current_completes() {
    let bpmn = mi_bpmn("true", "2");
    let exec = executor();
    let at = start(&exec, &bpmn).await;
    // Sequential: exactly ONE iteration is active at a time.
    assert_eq!(at.wait_activity["MIUser"].len(), 1);
    assert_eq!(at.pending_tasks.len(), 1);
    let aii0 = at.wait_activity["MIUser"][0].clone();

    let mid = parked(resume_iter(&exec, &bpmn, &at, "MIUser", Some(&aii0)).await);
    // The second iteration is now parked under a NEW activity id.
    assert_eq!(mid.waiting, vec!["MIUser".to_string()]);
    let bound = &mid.wait_activity["MIUser"];
    assert_eq!(bound.len(), 1);
    assert_ne!(bound[0], aii0, "iteration 1 mints its own activity id");
    assert_eq!(mid.pending_tasks.len(), 1);
    assert_eq!(mid.pending_tasks[0].activity_instance_id, bound[0]);

    let aii1 = bound[0].clone();
    let done = resume_iter(&exec, &bpmn, &mid, "MIUser", Some(&aii1)).await;
    match done {
        StatefulExecResult::Completed { visited_nodes, .. } => {
            assert!(visited_nodes.contains("E"));
        }
        other => panic!("expected completion after the last iteration, got {other:?}"),
    }
}

#[tokio::test]
async fn an_mi_resume_without_an_activity_instance_fails_closed() {
    let bpmn = mi_bpmn("false", "2");
    let exec = executor();
    let at = start(&exec, &bpmn).await;
    // A node-level resume (no aii — e.g. a stray channel relay) cannot pick an
    // iteration: the pass must fail rather than guess which wait it satisfied.
    let result = exec
        .resume(
            &proc(&bpmn, "p1"),
            "inst-1",
            &at.completed,
            at.variables.clone(),
            "MIUser",
            &Variables::new(),
            dep(),
            BTreeMap::new(),
            None,
            &at.waiting,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            at.activation_seq,
            &at.wait_activity,
            &at.mi_records,
            None,
        )
        .await;
    assert!(result.is_err(), "unscoped MI resume must fail closed");
}

#[test]
fn mi_scoped_var_codec_round_trips_typed_values() {
    use sutra_executor::variables::{mi_json_to_feel, mi_value_to_json};
    use sutra_feel::temporal::parse_at_literal;
    use sutra_feel::FeelValue;

    let due = parse_at_literal("2026-01-15").expect("date literal parses");
    let original = FeelValue::Map(
        [
            ("name".to_string(), FeelValue::String("a\"b".to_string())),
            ("qty".to_string(), FeelValue::from(42i64)),
            ("due".to_string(), due),
            (
                "tags".to_string(),
                FeelValue::List(vec![
                    FeelValue::String("x".to_string()),
                    parse_at_literal("PT1H30M").expect("duration literal parses"),
                ]),
            ),
        ]
        .into_iter()
        .collect(),
    );
    let decoded = mi_json_to_feel(&mi_value_to_json(&original));
    assert_eq!(decoded, original, "scoped vars round-trip typed");
    // Plain shapes ride the same path `json_to_feel` uses.
    assert_eq!(
        mi_json_to_feel(&serde_json::json!("s")),
        FeelValue::String("s".to_string())
    );
    // A user map that merely resembles the temporal tag is not retyped.
    let lookalike = serde_json::json!({
        "$sutra.feel.temporal": "date",
        "v": "not-a-date",
    });
    assert!(matches!(mi_json_to_feel(&lookalike), FeelValue::Map(_)));
}

fn mi_bpmn_with_condition(sequential: &str, cardinality: &str, condition: &str) -> String {
    format!(
        r#"<?xml version="1.0"?>
        <bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL"
                          xmlns:q="urn:sutra:q:1.0">
          <bpmn:process id="p1">
            <bpmn:startEvent id="S"/>
            <bpmn:userTask id="MIUser" name="MI review">
              <bpmn:extensionElements>
                <q:task candidateUsers="ann,alice"/>
              </bpmn:extensionElements>
              <bpmn:multiInstanceLoopCharacteristics isSequential="{sequential}">
                <bpmn:loopCardinality>{cardinality}</bpmn:loopCardinality>
                <bpmn:completionCondition>{condition}</bpmn:completionCondition>
              </bpmn:multiInstanceLoopCharacteristics>
            </bpmn:userTask>
            <bpmn:endEvent id="E"/>
            <bpmn:sequenceFlow id="f1" sourceRef="S" targetRef="MIUser"/>
            <bpmn:sequenceFlow id="f2" sourceRef="MIUser" targetRef="E"/>
          </bpmn:process>
        </bpmn:definitions>"#
    )
}

#[tokio::test]
async fn mi_publishes_live_nr_of_counters_while_iterations_run() {
    let bpmn = mi_bpmn("false", "2");
    let exec = executor();
    let at = start(&exec, &bpmn).await;
    // Flowable exposes the counters as live variables for the MI's whole lifetime:
    // two started-and-parked iterations, none completed yet.
    assert_eq!(at.variables.get("nrOfInstances"), Some(&num(2)));
    assert_eq!(at.variables.get("nrOfActiveInstances"), Some(&num(2)));
    assert_eq!(at.variables.get("nrOfCompletedInstances"), Some(&num(0)));

    let aii0 = at.wait_activity["MIUser"][0].clone();
    let mid = parked(resume_iter(&exec, &bpmn, &at, "MIUser", Some(&aii0)).await);
    assert_eq!(mid.variables.get("nrOfActiveInstances"), Some(&num(1)));
    assert_eq!(mid.variables.get("nrOfCompletedInstances"), Some(&num(1)));
}

#[tokio::test]
async fn completion_condition_on_nr_of_completed_exits_early() {
    // Flowable's canonical early-exit: finish as soon as one iteration completes;
    // the still-parked siblings are cancelled, not waited on.
    let bpmn = mi_bpmn_with_condition("false", "3", "nrOfCompletedInstances >= 1");
    let exec = executor();
    let at = start(&exec, &bpmn).await;
    assert_eq!(at.wait_activity["MIUser"].len(), 3);
    assert_eq!(at.pending_tasks.len(), 3);

    let aii0 = at.wait_activity["MIUser"][0].clone();
    let done = resume_iter(&exec, &bpmn, &at, "MIUser", Some(&aii0)).await;
    match done {
        StatefulExecResult::Completed { visited_nodes, .. } => {
            assert!(visited_nodes.contains("E"));
        }
        other => {
            panic!("completionCondition should end the MI after one completion, got {other:?}")
        }
    }
}

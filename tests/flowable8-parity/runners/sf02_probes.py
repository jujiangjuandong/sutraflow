#!/usr/bin/env python3
"""SF02 semantic probe driver — PAR-002..PAR-011 dual-engine comparisons.

Each scenario drives a real Flowable 8.0.0 (H2, :18081) and a real SutraFlow
(PostgreSQL 16, :18080) through the same BPMN semantics, asserts the expected
behavior on both, and records normalized observations + per-assertion results
to evidence/<run>.json/.log. Exit 0 only if every check in every selected
scenario passes.

Usage: python3 runners/sf02_probes.py [PAR-002 ...]   (default: all)
"""
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from lib_probe import (ROOT, EVIDENCE, Flowable, Sutra, Run, InfraFailure,
                       http, psql, poll, unique_e2e, ENGINE_DB, AUDIT_DB,
                       FB, SB, FB_AUTH)

FIXTURES = ROOT / "fixtures"
PKG_SRC = ROOT / "sutra-packages"


def fb_fixture(run, fb, name):
    return fb.deploy(FIXTURES / name)


def sutra_wait_for(run, sutra, channel, body, alias, timeout=20):
    """POST a SutraFlow channel message, resolve the instance by alias, and
    return (instance_id, wait_node_ids)."""
    status, _ = sutra.post(channel, body)
    run.checks.record(f"sutra.post_{channel}_2xx", 200 <= status < 300,
                      f"HTTP {status}")
    iid = poll(lambda: sutra.instance_by_alias(alias), timeout)
    run.checks.record("sutra.instance_found", bool(iid), f"iid={iid}")
    if not iid:
        return None, []
    rows = poll(lambda: sutra.wait_rows(iid) or None, timeout)
    return iid, sutra.wait_node_ids(iid)


def sutra_terminal_wait(run, sutra, iid, timeout=25):
    ok = poll(lambda: sutra.terminal(iid), timeout)
    run.checks.record("sutra.terminal", bool(ok), "instance_state.terminal_at")
    return bool(ok)


# ---------------------------------------------------------------- PAR-002
def par002():
    run = Run("PAR-002", "XOR branch")
    fb, su = Flowable(run.checks), Sutra(run.checks)
    try:
        su.deploy_package(PKG_SRC / "par002-xor")
        fb_fixture(run, fb, "par002-xor.bpmn20.xml") if (FIXTURES / "par002-xor.bpmn20.xml").exists() else None
    except InfraFailure as e:
        run.log(f"INFRA FAIL setup: {e}")
        return run.finish()

    obs = {}
    for route, want_task, want_end in (("a", "TaskA", "EndA"), ("b", "TaskB", "EndB")):
        tag = f"route-{route}"
        e2e = unique_e2e(f"PAR002-{tag}")
        sub = {}
        # ---- Flowable ----
        iid = fb.start("par002-xor", {"e2eId": e2e, "route": route})
        keys = poll(lambda: fb.task_keys(iid) or None, 15)
        sub["flowable_wait"] = keys
        run.checks.record(f"fb.{tag}.wait_node", keys == [want_task],
                          f"tasks={keys} expected [{want_task}]")
        tid = fb.tasks(iid)[0]["id"]
        st = fb.complete(tid)
        run.checks.record(f"fb.{tag}.complete_http", st == 200, f"HTTP {st}")
        run.checks.record(f"fb.{tag}.runtime_gone", fb.runtime_gone(iid), "404")
        hist = fb.historic_process(iid)
        sub["flowable_end"] = hist.get("endActivityId") if hist else None
        run.checks.record(f"fb.{tag}.end_node", sub["flowable_end"] == want_end,
                          f"endActivityId={sub['flowable_end']}")
        # ---- SutraFlow ----
        sid, waits = sutra_wait_for(run, su, "par2-start",
                                    {"e2eId": e2e, "route": route}, e2e)
        sub["sutra_wait"] = waits
        run.checks.record(f"su.{tag}.wait_node", waits == [want_task],
                          f"waiting={waits} expected [{want_task}]")
        if sid:
            chan = "par2-decide-a" if route == "a" else "par2-decide-b"
            st, _ = su.post(chan, {"e2eId": e2e})
            run.checks.record(f"su.{tag}.resume_2xx", 200 <= st < 300, f"HTTP {st}")
            sutra_terminal_wait(run, su, sid)
            seq = su.audit_seq(sid)
            sub["sutra_audit"] = seq
            run.checks.record(f"su.{tag}.end_node",
                              f"NODE_LEFT:{want_end}" in seq, f"seq={seq}")
            run.checks.record(f"su.{tag}.alias_retired", not su.alias_live(e2e),
                              "alias live=false")
        obs[tag] = sub
    run.observations["branches"] = obs
    fb.cleanup()
    return run.finish()


# ---------------------------------------------------------------- PAR-003
def par003():
    run = Run("PAR-003", "parallel fork/join")
    fb, su = Flowable(run.checks), Sutra(run.checks)
    try:
        su.deploy_package(PKG_SRC / "par003-parjoin")
        fb_fixture(run, fb, "par003-parjoin.bpmn20.xml")
    except InfraFailure as e:
        run.log(f"INFRA FAIL setup: {e}")
        return run.finish()
    e2e = unique_e2e("PAR003")
    obs = {}
    # Flowable
    iid = fb.start("par003-parjoin", {"e2eId": e2e})
    keys = poll(lambda: fb.task_keys(iid) or None, 15)
    obs["fb_wait_both"] = keys
    run.checks.record("fb.both_wait", keys == ["TaskA", "TaskB"], f"tasks={keys}")
    ta = next(t for t in fb.tasks(iid) if t["taskDefinitionKey"] == "TaskA")
    fb.complete(ta["id"])
    time.sleep(0.5)
    keys_mid = fb.task_keys(iid)
    obs["fb_after_A"] = keys_mid
    run.checks.record("fb.join_holds", keys_mid == ["TaskB"],
                      f"tasks after A={keys_mid} (join must wait for B)")
    tb = next(t for t in fb.tasks(iid) if t["taskDefinitionKey"] == "TaskB")
    fb.complete(tb["id"])
    run.checks.record("fb.runtime_gone", fb.runtime_gone(iid), "404")
    hist = fb.historic_process(iid)
    obs["fb_end"] = hist.get("endActivityId") if hist else None
    run.checks.record("fb.end_node", obs["fb_end"] == "End", f"{obs['fb_end']}")
    # SutraFlow
    sid, waits = sutra_wait_for(run, su, "par3-start", {"e2eId": e2e}, e2e)
    obs["su_wait_both"] = waits
    run.checks.record("su.both_wait", waits == ["TaskA", "TaskB"], f"{waits}")
    if sid:
        st, _ = su.post("par3-decide-a", {"e2eId": e2e})
        run.checks.record("su.resume_a_2xx", 200 <= st < 300, f"HTTP {st}")
        time.sleep(0.7)
        mid = su.wait_node_ids(sid)
        obs["su_after_A"] = mid
        run.checks.record("su.join_holds", mid == ["TaskB"] and not su.terminal(sid),
                          f"waits={mid} terminal={su.terminal(sid)}")
        st, _ = su.post("par3-decide-b", {"e2eId": e2e})
        run.checks.record("su.resume_b_2xx", 200 <= st < 300, f"HTTP {st}")
        sutra_terminal_wait(run, su, sid)
        seq = su.audit_seq(sid)
        obs["su_audit"] = seq
        run.checks.record("su.end_node", "NODE_LEFT:End" in seq, f"seq={seq}")
    run.observations["observations"] = obs
    fb.cleanup()
    return run.finish()


# ---------------------------------------------------------------- PAR-004
def par004():
    run = Run("PAR-004", "inclusive fork/join")
    fb, su = Flowable(run.checks), Sutra(run.checks)
    try:
        su.deploy_package(PKG_SRC / "par004-incjoin")
        fb_fixture(run, fb, "par004-incjoin.bpmn20.xml")
    except InfraFailure as e:
        run.log(f"INFRA FAIL setup: {e}")
        return run.finish()
    obs = {}
    for take_a, take_b, tag in ((True, True, "both"), (True, False, "onlyA")):
        sub = {}
        e2e = unique_e2e(f"PAR004-{tag}")
        # Flowable
        iid = fb.start("par004-incjoin",
                       {"e2eId": e2e, "takeA": take_a, "takeB": take_b})
        keys = poll(lambda: fb.task_keys(iid) or None, 15)
        want = sorted(["TaskA"] + (["TaskB"] if take_b else []))
        sub["fb_wait"] = keys
        run.checks.record(f"fb.{tag}.wait", keys == want, f"{keys} want {want}")
        fb.complete_all(iid)
        run.checks.record(f"fb.{tag}.runtime_gone", fb.runtime_gone(iid), "404")
        hist = fb.historic_process(iid)
        sub["fb_end"] = hist.get("endActivityId") if hist else None
        run.checks.record(f"fb.{tag}.end", sub["fb_end"] == "End", f"{sub['fb_end']}")
        # SutraFlow
        sid, waits = sutra_wait_for(run, su, "par4-start",
                                    {"e2eId": e2e, "takeA": take_a, "takeB": take_b}, e2e)
        sub["su_wait"] = waits
        run.checks.record(f"su.{tag}.wait", waits == want, f"{waits} want {want}")
        if sid:
            for node, chan in (("TaskA", "par4-decide-a"), ("TaskB", "par4-decide-b")):
                if node in waits:
                    st, _ = su.post(chan, {"e2eId": e2e})
                    run.checks.record(f"su.{tag}.resume_{node}_2xx",
                                      200 <= st < 300, f"HTTP {st}")
                    time.sleep(0.4)
            sutra_terminal_wait(run, su, sid)
            seq = su.audit_seq(sid)
            sub["su_audit"] = seq
            run.checks.record(f"su.{tag}.end", "NODE_LEFT:End" in seq, f"{seq}")
        obs[tag] = sub
    run.observations["runs"] = obs
    fb.cleanup()
    return run.finish()


# ---------------------------------------------------------------- PAR-005
def par005():
    run = Run("PAR-005", "same node entered twice")
    fb, su = Flowable(run.checks), Sutra(run.checks)
    try:
        su.deploy_package(PKG_SRC / "par005-loop")
        fb_fixture(run, fb, "par005-loop.bpmn20.xml")
    except InfraFailure as e:
        run.log(f"INFRA FAIL setup: {e}")
        return run.finish()
    e2e = unique_e2e("PAR005")
    obs = {}
    # Flowable: two passes through TaskReview
    iid = fb.start("par005-loop", {"e2eId": e2e})
    keys = poll(lambda: fb.task_keys(iid) or None, 15)
    run.checks.record("fb.wait1", keys == ["TaskReview"], f"{keys}")
    t1 = fb.tasks(iid)[0]
    fb.complete(t1["id"], {"verdict": "revise"})
    keys2 = poll(lambda: fb.task_keys(iid) or None, 15)
    run.checks.record("fb.wait2_same_node", keys2 == ["TaskReview"], f"{keys2}")
    t2 = fb.tasks(iid)[0]
    fb.complete(t2["id"], {"verdict": "approve"})
    run.checks.record("fb.runtime_gone", fb.runtime_gone(iid), "404")
    acts = fb.activity_ids(iid)
    obs["fb_TaskReview_entries"] = acts.count("TaskReview")
    run.checks.record("fb.node_entered_twice", obs["fb_TaskReview_entries"] == 2,
                      f"historic TaskReview count={obs['fb_TaskReview_entries']}")
    # SutraFlow
    sid, waits = sutra_wait_for(run, su, "par5-start", {"e2eId": e2e}, e2e)
    run.checks.record("su.wait1", waits == ["TaskReview"], f"{waits}")
    if sid:
        st, _ = su.post("par5-review", {"e2eId": e2e, "verdict": "revise"})
        run.checks.record("su.resume1_2xx", 200 <= st < 300, f"HTTP {st}")
        w2 = poll(lambda: su.wait_node_ids(sid) or None, 15)
        run.checks.record("su.wait2_same_node", w2 == ["TaskReview"], f"{w2}")
        st, _ = su.post("par5-review", {"e2eId": e2e, "verdict": "approve"})
        run.checks.record("su.resume2_2xx", 200 <= st < 300, f"HTTP {st}")
        sutra_terminal_wait(run, su, sid)
        n = su.node_enter_count(sid, "TaskReview")
        obs["su_TaskReview_entries"] = n
        run.checks.record("su.node_entered_twice", n == 2, f"NODE_ENTERED count={n}")
        seq = su.audit_seq(sid)
        obs["su_audit"] = seq
        run.checks.record("su.end_node", "NODE_LEFT:End" in seq, f"{seq}")
    run.observations["observations"] = obs
    fb.cleanup()
    return run.finish()


# ---------------------------------------------------------------- PAR-006
def par006():
    run = Run("PAR-006", "two parallel waits (no join)")
    fb, su = Flowable(run.checks), Sutra(run.checks)
    try:
        su.deploy_package(PKG_SRC / "par006-parwaits")
        fb_fixture(run, fb, "par006-parwaits.bpmn20.xml")
    except InfraFailure as e:
        run.log(f"INFRA FAIL setup: {e}")
        return run.finish()
    e2e = unique_e2e("PAR006")
    obs = {}
    # Flowable
    iid = fb.start("par006-parwaits", {"e2eId": e2e})
    keys = poll(lambda: fb.task_keys(iid) or None, 15)
    run.checks.record("fb.both_wait", keys == ["TaskA", "TaskB"], f"{keys}")
    ta = next(t for t in fb.tasks(iid) if t["taskDefinitionKey"] == "TaskA")
    fb.complete(ta["id"])
    time.sleep(0.5)
    keys_mid = fb.task_keys(iid)
    obs["fb_after_A"] = keys_mid
    run.checks.record("fb.still_waiting_B", keys_mid == ["TaskB"], f"{keys_mid}")
    run.checks.record("fb.not_ended_after_A",
                      fb.runtime_gone(iid, timeout_s=3) is False,
                      "instance must still be running")
    tb = next(t for t in fb.tasks(iid) if t["taskDefinitionKey"] == "TaskB")
    fb.complete(tb["id"])
    run.checks.record("fb.runtime_gone", fb.runtime_gone(iid), "404")
    acts = set(fb.activity_ids(iid))
    obs["fb_end_activities"] = sorted(acts)
    run.checks.record("fb.both_ends", {"EndA", "EndB"} <= acts, f"{sorted(acts)}")
    # SutraFlow
    sid, waits = sutra_wait_for(run, su, "par6-start", {"e2eId": e2e}, e2e)
    run.checks.record("su.both_wait", waits == ["TaskA", "TaskB"], f"{waits}")
    if sid:
        st, _ = su.post("par6-decide-a", {"e2eId": e2e})
        run.checks.record("su.resume_a_2xx", 200 <= st < 300, f"HTTP {st}")
        time.sleep(0.7)
        mid = su.wait_node_ids(sid)
        obs["su_after_A"] = mid
        run.checks.record("su.still_waiting_B", mid == ["TaskB"], f"{mid}")
        run.checks.record("su.not_terminal_after_A", not su.terminal(sid),
                          "terminal_at must be unset")
        st, _ = su.post("par6-decide-b", {"e2eId": e2e})
        run.checks.record("su.resume_b_2xx", 200 <= st < 300, f"HTTP {st}")
        sutra_terminal_wait(run, su, sid)
        seq = su.audit_seq(sid)
        obs["su_audit"] = seq
        run.checks.record("su.both_ends",
                          "NODE_LEFT:EndA" in seq and "NODE_LEFT:EndB" in seq,
                          f"{seq}")
    run.observations["observations"] = obs
    fb.cleanup()
    return run.finish()


# ---------------------------------------------------------------- PAR-007
def par007():
    run = Run("PAR-007", "interrupting timer boundary")
    fb, su = Flowable(run.checks), Sutra(run.checks)
    try:
        su.deploy_package(PKG_SRC / "par007-timer-int")
        fb_fixture(run, fb, "par007-timer-int.bpmn20.xml")
    except InfraFailure as e:
        run.log(f"INFRA FAIL setup: {e}")
        return run.finish()
    e2e = unique_e2e("PAR007")
    obs = {}
    # Flowable — never complete the task; timer must fire
    iid = fb.start("par007-timer-int", {"e2eId": e2e})
    keys = poll(lambda: fb.task_keys(iid) or None, 15)
    run.checks.record("fb.wait", keys == ["WaitTask"], f"{keys}")
    gone = poll(lambda: fb.runtime_gone(iid, timeout_s=3), 15)
    run.checks.record("fb.timer_fired_runtime_gone", bool(gone), "instance ended by timer")
    hist = fb.historic_process(iid)
    obs["fb_end"] = hist.get("endActivityId") if hist else None
    obs["fb_state"] = hist.get("state") if hist else None
    run.checks.record("fb.end_late", obs["fb_end"] == "EndLate",
                      f"endActivityId={obs['fb_end']} state={obs['fb_state']}")
    acts = fb.activity_ids(iid)
    obs["fb_activities"] = acts
    run.checks.record("fb.wait_task_cancelled",
                      "WaitTask" in acts and "EndOnTime" not in acts,
                      f"activities={acts}")
    # SutraFlow
    sid, waits = sutra_wait_for(run, su, "par7-start", {"e2eId": e2e}, e2e)
    run.checks.record("su.wait", waits == ["WaitTask"], f"{waits}")
    if sid:
        ok = poll(lambda: su.terminal(sid), 20)
        run.checks.record("su.timer_fired_terminal", bool(ok),
                          "terminal via timer boundary")
        time.sleep(0.5)
        seq = su.audit_seq(sid)
        obs["su_audit"] = seq
        run.checks.record("su.end_late", "NODE_LEFT:EndLate" in seq
                          and "NODE_LEFT:EndOnTime" not in seq, f"{seq}")
        left = su.wait_node_ids(sid)
        run.checks.record("su.wait_cleaned", left == [], f"waits={left}")
    run.observations["observations"] = obs
    fb.cleanup()
    return run.finish()


# ---------------------------------------------------------------- PAR-008
def par008():
    run = Run("PAR-008", "non-interrupting timer boundary")
    fb, su = Flowable(run.checks), Sutra(run.checks)
    try:
        su.deploy_package(PKG_SRC / "par008-timer-nonint")
        fb_fixture(run, fb, "par008-timer-nonint.bpmn20.xml")
    except InfraFailure as e:
        run.log(f"INFRA FAIL setup: {e}")
        return run.finish()
    e2e = unique_e2e("PAR008")
    obs = {}
    # Flowable
    iid = fb.start("par008-timer-nonint", {"e2eId": e2e})
    keys = poll(lambda: fb.task_keys(iid) or None, 15)
    run.checks.record("fb.wait", keys == ["WaitTask"], f"{keys}")
    # wait for the boundary path to execute: poll historic activities for EndLate
    def late_done():
        return any(a.get("activityId") == "EndLate" and a.get("endTime")
                   for a in fb.historic_activities(iid))
    fired = poll(late_done, 20)
    run.checks.record("fb.boundary_fired", bool(fired), "EndLate reached")
    keys_mid = fb.task_keys(iid)
    obs["fb_wait_after_timer"] = keys_mid
    run.checks.record("fb.host_still_waiting", keys_mid == ["WaitTask"],
                      f"tasks={keys_mid} (non-interrupting keeps wait)")
    tid = fb.tasks(iid)[0]["id"]
    fb.complete(tid)
    run.checks.record("fb.runtime_gone", fb.runtime_gone(iid), "404")
    acts = set(fb.activity_ids(iid))
    obs["fb_activities"] = sorted(acts)
    run.checks.record("fb.both_paths", {"EndLate", "EndOnTime"} <= acts,
                      f"{sorted(acts)}")
    # SutraFlow
    sid, waits = sutra_wait_for(run, su, "par8-start", {"e2eId": e2e}, e2e)
    run.checks.record("su.wait", waits == ["WaitTask"], f"{waits}")
    if sid:
        def su_late():
            return "NODE_LEFT:EndLate" in su.audit_seq(sid)
        fired = poll(su_late, 20)
        run.checks.record("su.boundary_fired", bool(fired), "EndLate in audit")
        mid = su.wait_node_ids(sid)
        obs["su_wait_after_timer"] = mid
        run.checks.record("su.host_still_waiting", mid == ["WaitTask"],
                          f"waits={mid}")
        st, _ = su.post("par8-decide", {"e2eId": e2e})
        run.checks.record("su.resume_2xx", 200 <= st < 300, f"HTTP {st}")
        sutra_terminal_wait(run, su, sid)
        seq = su.audit_seq(sid)
        obs["su_audit"] = seq
        run.checks.record("su.both_paths",
                          "NODE_LEFT:EndLate" in seq and "NODE_LEFT:EndOnTime" in seq,
                          f"{seq}")
    run.observations["observations"] = obs
    fb.cleanup()
    return run.finish()


# ---------------------------------------------------------------- PAR-009
def par009():
    run = Run("PAR-009", "subprocess variable scope")
    fb, su = Flowable(run.checks), Sutra(run.checks)
    try:
        su.deploy_package(PKG_SRC / "par009-subscope")
        fb_fixture(run, fb, "par009-subscope.bpmn20.xml")
    except InfraFailure as e:
        run.log(f"INFRA FAIL setup: {e}")
        return run.finish()
    e2e = unique_e2e("PAR009")
    obs = {}
    # Flowable: complete InnerWait with a variable; check parent visibility
    iid = fb.start("par009-subscope", {"e2eId": e2e, "parentVal": "P"})
    keys = poll(lambda: fb.task_keys(iid) or None, 15)
    run.checks.record("fb.inner_wait", keys == ["InnerWait"], f"{keys}")
    inner = fb.tasks(iid)[0]
    fb.complete(inner["id"], {"innerSecret": "I"})
    keys2 = poll(lambda: fb.task_keys(iid) or None, 15)
    obs["fb_parent_wait"] = keys2
    run.checks.record("fb.reaches_parent_wait",
                      keys2 in (["ParentWait"], ["ParentWaitLeak"]), f"{keys2}")
    # while parked at the parent wait, inspect process-instance variables
    code, vars_resp = http("GET",
                           f"{FB}/runtime/process-instances/{iid}/variables",
                           auth=FB_AUTH)
    var_names = sorted(v.get("name") for v in vars_resp) if isinstance(vars_resp, list) else vars_resp
    obs["fb_process_vars_at_parent"] = var_names
    leaked = isinstance(vars_resp, list) and any(
        v.get("name") == "innerSecret" for v in vars_resp)
    # Flowable 8.0.0 observed semantic: variables passed to task.complete() are
    # stored on the process-instance execution (scope "global") even when the
    # task sits inside an embedded subprocess — verified via
    # historic-variable-instances (executionId == processInstanceId).
    run.checks.record("fb.inner_var_propagates_to_pi", leaked,
                      f"vars={var_names}")
    # complete whatever parent wait appeared
    for t in fb.tasks(iid):
        fb.complete(t["id"])
    run.checks.record("fb.runtime_gone", fb.runtime_gone(iid), "404")
    # SutraFlow — scoped waits are unsupported (SF02-B): the engine must fail
    # EXPLICITLY (INSTANCE_FAILED / refused inbound + diagnostic), never bypass
    # the wait silently. A first-pass failure leaves no live alias, so
    # correlate via the audit spool like PAR-010.
    marker = su.audit_marker()
    st, _ = su.post("par9-start", {"e2eId": e2e, "parentVal": "P"})
    run.checks.record("su.post_par9-start_refused_or_2xx",
                      st == 500 or 200 <= st < 300, f"HTTP {st}")
    sid = poll(lambda: su.instance_started_since(su.deployment_id, marker), 20)
    run.checks.record("su.instance_found", bool(sid), f"iid={sid}")
    if sid:
        ok = poll(lambda: su.failed(sid), 20)
        run.checks.record("su.explicit_failure", bool(ok),
                          "INSTANCE_FAILED (scoped wait unsupported)")
        diag = psql(AUDIT_DB,
                    "SELECT coalesce(diagnostic_code,'')||' '||"
                    "coalesce(diagnostic_json,'') FROM audit_event "
                    f"WHERE instance_id='{sid}' AND event_type='INSTANCE_FAILED' "
                    "LIMIT 1")
        obs["su_diagnostic"] = diag
        run.checks.record("su.failure_code_present",
                          "WAIT.UNSUPPORTED_CONTEXT" in diag, f"code={diag}")
        seq = su.audit_seq(sid)
        obs["su_audit"] = seq
        run.checks.record("su.no_silent_bypass",
                          "NODE_ENTERED:ParentWait" not in seq
                          and "INSTANCE_COMPLETED" not in seq,
                          f"{seq}")
    run.observations["observations"] = obs
    fb.cleanup()
    return run.finish()


# ---------------------------------------------------------------- PAR-010
def par010():
    run = Run("PAR-010", "parallel+sequential multi-instance")
    fb, su = Flowable(run.checks), Sutra(run.checks)
    try:
        su.deploy_package(PKG_SRC / "par010-mi")
        fb_fixture(run, fb, "par010-mi.bpmn20.xml")
    except InfraFailure as e:
        run.log(f"INFRA FAIL setup: {e}")
        return run.finish()
    e2e = unique_e2e("PAR010")
    obs = {}
    # Flowable
    iid = fb.start("par010-mi", {"e2eId": e2e})
    run.checks.record("fb.runtime_gone", fb.runtime_gone(iid, timeout_s=20), "404")
    hist = fb.historic_process(iid)
    obs["fb_state"] = hist.get("state") if hist else None
    obs["fb_end"] = hist.get("endActivityId") if hist else None
    run.checks.record("fb.completed", obs["fb_state"] == "completed",
                      f"state={obs['fb_state']}")
    acts = fb.activity_ids(iid)
    obs["fb_MIPar_count"] = acts.count("MIPar")
    obs["fb_MISeq_count"] = acts.count("MISeq")
    run.checks.record("fb.mi_par_3_execs", obs["fb_MIPar_count"] == 3,
                      f"MIPar historic activities={obs['fb_MIPar_count']}")
    run.checks.record("fb.mi_seq_2_execs", obs["fb_MISeq_count"] == 2,
                      f"MISeq historic activities={obs['fb_MISeq_count']}")
    # SutraFlow — the instance completes and its alias+state rows are deleted
    # before any poll can see them, so correlate via the audit spool instead.
    marker = su.audit_marker()
    st, _ = su.post("par10-start", {"e2eId": e2e})
    run.checks.record("su.start_2xx", 200 <= st < 300, f"HTTP {st}")
    sid = poll(lambda: su.instance_started_since(su.deployment_id, marker), 20)
    run.checks.record("su.instance_found", bool(sid), f"iid={sid}")
    if sid:
        # MI manualTasks complete inline; terminal state may already be gone —
        # INSTANCE_COMPLETED in audit is the durable terminal signal.
        ok = poll(lambda: su.terminal(sid) or su.instance_row_gone(sid)
                  or su.audit_event_exists(sid, "INSTANCE_COMPLETED"), 20)
        run.checks.record("su.terminal", bool(ok),
                          "terminal_at, row gone, or INSTANCE_COMPLETED")
        failed = su.failed(sid)
        run.checks.record("su.not_failed", not failed, "INSTANCE_FAILED absent")
        seq = su.audit_seq(sid)
        obs["su_audit"] = seq
        obs["su_MIPar_entered"] = su.node_enter_count(sid, "MIPar")
        obs["su_MISeq_entered"] = su.node_enter_count(sid, "MISeq")
        # Flowable parity: MI iterations are individually visible executions.
        # SutraFlow runs the loop inline — per-iteration activity identity is a
        # recorded SF02-02 gap, asserted here so the divergence is explicit.
        run.checks.record("su.mi_par_iterations",
                          obs["su_MIPar_entered"] == 3,
                          f"NODE_ENTERED MIPar={obs['su_MIPar_entered']} want 3")
        run.checks.record("su.mi_seq_iterations",
                          obs["su_MISeq_entered"] == 2,
                          f"NODE_ENTERED MISeq={obs['su_MISeq_entered']} want 2")
        run.checks.record("su.end_node", "NODE_LEFT:End" in seq, f"{seq}")
    run.observations["observations"] = obs
    fb.cleanup()
    return run.finish()


# ---------------------------------------------------------------- PAR-011
def par011():
    """PAR-011 — parallel MI userTask x2. SF02 recorded this as explicitly
    UNSUPPORTED (load-time rejection); SF04-B made it a real capability, so
    the probe now asserts the supported behavior — the dedicated per-iteration
    independence checks live in PAR-012/PAR-013."""
    run = Run("PAR-011", "parallel MI userTask (SF04-B supported)")
    fb, su = Flowable(run.checks), Sutra(run.checks)
    try:
        dep = su.deploy_package(PKG_SRC / "par011-mi-user")
        fb_fixture(run, fb, "par011-mi-user.bpmn20.xml")
    except InfraFailure as e:
        run.log(f"INFRA FAIL setup: {e}")
        return run.finish()
    import ht_jwt
    import ht_lib
    api = ht_lib.TaskApi(dep)
    token = ht_jwt.mint("alice", tenant="parity")

    e2e = unique_e2e("PAR011")
    obs = {}
    # Flowable: parallel MI userTask x2 -> two runtime tasks
    iid = fb.start("par011-mi-user", {"e2eId": e2e})
    keys = poll(lambda: fb.task_keys(iid) or None, 15)
    obs["fb_wait"] = keys
    run.checks.record("fb.two_mi_tasks", keys == ["MIUser", "MIUser"], f"{keys}")
    fb.complete_all(iid)
    run.checks.record("fb.runtime_gone", fb.runtime_gone(iid), "404")

    # SutraFlow: the same model now deploys and parks two iterations.
    st, _ = su.post("par11-start", {"e2eId": e2e})
    run.checks.record("su.start_2xx", 200 <= st < 300, f"HTTP {st}")
    sid = poll(lambda: su.instance_by_alias(e2e), 20)
    run.checks.record("su.instance_found", bool(sid), f"iid={sid}")
    if sid:
        open_tasks = poll(lambda: _mi_open_tasks(dep, sid) or None, 20)
        obs["su_tasks"] = open_tasks
        run.checks.record("su.two_open_tasks", len(open_tasks or []) == 2,
                          f"{open_tasks}")
        for t in (open_tasks or []):
            api.claim(token, t[0])
            st, resp = api.complete(token, t[0])
            run.checks.record(f"su.complete_{t[0][:8]}", st == 200,
                              f"HTTP {st} {resp}")
        sutra_terminal_wait(run, su, sid)
    run.observations["observations"] = obs
    fb.cleanup()
    return run.finish()


# ---------------------------------------------------------------- PAR-012
def _mi_wait_aiis(su, iid):
    """(node_id, activity_instance_id) pairs of the instance's open wait rows."""
    out = psql(ENGINE_DB,
               "SELECT node_id||'|'||activity_instance_id FROM waiting_event "
               f"WHERE instance_id='{iid}' AND status='WAITING' ORDER BY node_id")
    return [tuple(l.split("|")) for l in out.splitlines() if l] if out else []


def _mi_open_tasks(dep, iid):
    import ht_lib
    return [r for r in ht_lib.task_rows(dep)
            if r[5] == iid and r[1] in ("OPEN", "ASSIGNED")]


def par012():
    """PAR-012 — parallel MI userTask x2: two independent iterations."""
    run = Run("PAR-012", "parallel MI userTask")
    fb, su = Flowable(run.checks), Sutra(run.checks)
    try:
        dep = su.deploy_package(PKG_SRC / "par012-mi-user-par")
        fb_fixture(run, fb, "par012-mi-user-par.bpmn20.xml")
    except InfraFailure as e:
        run.log(f"INFRA FAIL setup: {e}")
        return run.finish()

    import ht_jwt
    import ht_lib
    api = ht_lib.TaskApi(dep)
    token = ht_jwt.mint("alice", tenant="parity")

    obs = {}
    # ---- Flowable reference ----
    e2e_fb = unique_e2e("PAR012FB")
    iid_fb = fb.start("par012-mi-user-par", {"e2eId": e2e_fb})
    keys = poll(lambda: fb.task_keys(iid_fb) or None, 15)
    obs["fb_wait"] = keys
    run.checks.record("fb.two_mi_tasks", keys == ["MIUser", "MIUser"], f"{keys}")
    tids = [t["id"] for t in fb.tasks(iid_fb)]
    run.checks.record("fb.two_task_ids", len(set(tids)) == 2, f"{tids}")
    fb.complete(tids[0])
    mid = poll(lambda: fb.task_keys(iid_fb) or None, 10)
    obs["fb_after_one"] = mid
    run.checks.record("fb.one_task_left", mid == ["MIUser"], f"{mid}")
    fb.complete_all(iid_fb)
    run.checks.record("fb.ended", fb.runtime_gone(iid_fb), "404")

    # ---- SutraFlow ----
    e2e = unique_e2e("PAR012")
    st, _ = su.post("par12-start", {"e2eId": e2e})
    run.checks.record("su.start_2xx", 200 <= st < 300, f"HTTP {st}")
    sid = poll(lambda: su.instance_by_alias(e2e), 20)
    run.checks.record("su.instance_found", bool(sid), f"iid={sid}")
    if not sid:
        run.observations["observations"] = obs
        fb.cleanup()
        return run.finish()

    waits = poll(lambda: _mi_wait_aiis(su, sid) or None, 20)
    obs["su_waits"] = waits
    mi_waits = [w for w in (waits or []) if w[0] == "MIUser"]
    run.checks.record("su.two_wait_rows", len(mi_waits) == 2, f"{mi_waits}")
    run.checks.record("su.distinct_aii",
                      len({w[1] for w in mi_waits}) == 2 and all(w[1] for w in mi_waits),
                      f"{mi_waits}")

    open_tasks = poll(lambda: _mi_open_tasks(dep, sid) or None, 20)
    obs["su_tasks"] = open_tasks
    run.checks.record("su.two_open_tasks", len(open_tasks or []) == 2,
                      f"{open_tasks}")
    run.checks.record("su.task_aii_match_waits",
                      {r[6] for r in (open_tasks or [])}
                      == {w[1] for w in mi_waits},
                      f"tasks={[r[6] for r in (open_tasks or [])]} waits={[w[1] for w in mi_waits]}")

    if open_tasks and len(open_tasks) == 2:
        t0 = open_tasks[0]
        st, resp = api.claim(token, t0[0])
        run.checks.record("su.claim_t0", st == 200, f"HTTP {st} {resp}")
        st, resp = api.complete(token, t0[0])
        run.checks.record("su.complete_t0", st == 200, f"HTTP {st} {resp}")
        # The sibling iteration must remain parked — one wait row, one open task.
        time.sleep(1.5)
        waits_mid = _mi_wait_aiis(su, sid)
        obs["su_waits_after_one"] = waits_mid
        mi_mid = [w for w in waits_mid if w[0] == "MIUser"]
        run.checks.record("su.one_wait_left", len(mi_mid) == 1
                          and mi_mid[0][1] != t0[6], f"{mi_mid} vs t0.aii={t0[6]}")
        still = _mi_open_tasks(dep, sid)
        obs["su_tasks_after_one"] = still
        run.checks.record("su.one_task_open",
                          len(still) == 1 and still[0][0] != t0[0], f"{still}")
        run.checks.record("su.t0_completed",
                          (ht_lib.task_row(dep, t0[0]) or [None])[1] == "COMPLETED",
                          str(ht_lib.task_row(dep, t0[0])))
        if still:
            st, _ = api.claim(token, still[0][0])
            st, resp = api.complete(token, still[0][0])
            run.checks.record("su.complete_t1", st == 200, f"HTTP {st} {resp}")
    sutra_terminal_wait(run, su, sid)
    gone = poll(lambda: not _mi_wait_aiis(su, sid), 10)
    run.checks.record("su.waits_resolved", bool(gone), "no open wait rows")
    seq = su.audit_seq(sid)
    obs["su_audit"] = seq
    run.checks.record("su.node_left_miuser",
                      seq.count("NODE_LEFT:MIUser") == 1, f"{seq}")
    run.observations["observations"] = obs
    fb.cleanup()
    return run.finish()


# ---------------------------------------------------------------- PAR-013
def par013():
    """PAR-013 — sequential MI userTask x2: strict serial iterations."""
    run = Run("PAR-013", "sequential MI userTask")
    fb, su = Flowable(run.checks), Sutra(run.checks)
    try:
        dep = su.deploy_package(PKG_SRC / "par013-mi-user-seq")
        fb_fixture(run, fb, "par013-mi-user-seq.bpmn20.xml")
    except InfraFailure as e:
        run.log(f"INFRA FAIL setup: {e}")
        return run.finish()

    import ht_jwt
    import ht_lib
    api = ht_lib.TaskApi(dep)
    token = ht_jwt.mint("alice", tenant="parity")

    obs = {}
    # ---- Flowable reference ----
    iid_fb = fb.start("par013-mi-user-seq", {"e2eId": unique_e2e("PAR013FB")})
    t1 = poll(lambda: fb.tasks(iid_fb) or None, 15)
    run.checks.record("fb.one_task_at_a_time", len(t1 or []) == 1, f"{t1}")
    obs["fb_first_task"] = [t.get("id") for t in (t1 or [])]
    fb.complete(t1[0]["id"])
    t2 = poll(lambda: fb.tasks(iid_fb) or None, 15)
    run.checks.record("fb.second_task", len(t2 or []) == 1
                      and t2[0]["id"] != t1[0]["id"], f"{t2}")
    fb.complete_all(iid_fb)
    run.checks.record("fb.ended", fb.runtime_gone(iid_fb), "404")

    # ---- SutraFlow ----
    e2e = unique_e2e("PAR013")
    st, _ = su.post("par13-start", {"e2eId": e2e})
    run.checks.record("su.start_2xx", 200 <= st < 300, f"HTTP {st}")
    sid = poll(lambda: su.instance_by_alias(e2e), 20)
    run.checks.record("su.instance_found", bool(sid), f"iid={sid}")
    if not sid:
        run.observations["observations"] = obs
        fb.cleanup()
        return run.finish()

    waits = poll(lambda: _mi_wait_aiis(su, sid) or None, 20)
    obs["su_waits_initial"] = waits
    mi_waits = [w for w in (waits or []) if w[0] == "MIUser"]
    run.checks.record("su.one_iteration_parked", len(mi_waits) == 1, f"{mi_waits}")
    open_tasks = poll(lambda: _mi_open_tasks(dep, sid) or None, 20)
    run.checks.record("su.one_task_initial", len(open_tasks or []) == 1,
                      f"{open_tasks}")

    if open_tasks and len(open_tasks) == 1:
        t0 = open_tasks[0]
        aii0 = t0[6]
        st, _ = api.claim(token, t0[0])
        st, resp = api.complete(token, t0[0])
        run.checks.record("su.complete_iter0", st == 200, f"HTTP {st} {resp}")
        time.sleep(1.5)
        # Sequential: iteration 1 must now be parked — exactly one wait + one task,
        # under a DIFFERENT activity_instance_id, instance still open.
        waits2 = poll(lambda: (_mi_wait_aiis(su, sid) or None), 15)
        mi2 = [w for w in (waits2 or []) if w[0] == "MIUser"]
        obs["su_waits_iter1"] = mi2
        run.checks.record("su.iter1_parked", len(mi2) == 1
                          and mi2[0][1] != aii0, f"{mi2} vs aii0={aii0}")
        open2 = poll(lambda: _mi_open_tasks(dep, sid) or None, 15)
        run.checks.record("su.iter1_task", len(open2 or []) == 1
                          and open2[0][6] != aii0, f"{open2}")
        run.checks.record("su.not_terminal_yet", not su.terminal(sid), "")
        if open2 and len(open2) == 1:
            st, _ = api.claim(token, open2[0][0])
            st, resp = api.complete(token, open2[0][0])
            run.checks.record("su.complete_iter1", st == 200, f"HTTP {st} {resp}")
    sutra_terminal_wait(run, su, sid)
    seq = su.audit_seq(sid)
    obs["su_audit"] = seq
    run.checks.record("su.node_left_once", seq.count("NODE_LEFT:MIUser") == 1, f"{seq}")
    run.observations["observations"] = obs
    fb.cleanup()
    return run.finish()


# ---------------------------------------------------------------- PAR-014
def par014():
    """PAR-014 — collection-driven parallel MI userTask: one iteration per
    element of the start payload's `items` list (loopDataInputRef +
    inputDataItem)."""
    run = Run("PAR-014", "collection MI userTask")
    fb, su = Flowable(run.checks), Sutra(run.checks)
    try:
        dep = su.deploy_package(PKG_SRC / "par014-mi-coll")
        fb_fixture(run, fb, "par014-mi-coll.bpmn20.xml")
    except InfraFailure as e:
        run.log(f"INFRA FAIL setup: {e}")
        return run.finish()

    import ht_jwt
    import ht_lib
    api = ht_lib.TaskApi(dep)
    token = ht_jwt.mint("alice", tenant="parity")
    items = ["alpha", "beta", "gamma"]

    obs = {}
    # ---- Flowable reference ----
    iid_fb = fb.start("par014-mi-coll",
                      {"e2eId": unique_e2e("PAR014FB"), "items": items})
    keys = poll(lambda: fb.task_keys(iid_fb) or None, 15)
    obs["fb_wait"] = keys
    run.checks.record("fb.three_mi_tasks", keys == ["MIUser"] * 3, f"{keys}")
    fb.complete_all(iid_fb)
    run.checks.record("fb.ended", fb.runtime_gone(iid_fb), "404")

    # ---- SutraFlow ----
    e2e = unique_e2e("PAR014")
    st, _ = su.post("par14-start", {"e2eId": e2e, "items": items})
    run.checks.record("su.start_2xx", 200 <= st < 300, f"HTTP {st}")
    sid = poll(lambda: su.instance_by_alias(e2e), 20)
    run.checks.record("su.instance_found", bool(sid), f"iid={sid}")
    if not sid:
        run.observations["observations"] = obs
        fb.cleanup()
        return run.finish()

    waits = poll(lambda: _mi_wait_aiis(su, sid) or None, 20)
    obs["su_waits"] = waits
    mi_waits = [w for w in (waits or []) if w[0] == "MIUser"]
    run.checks.record("su.three_wait_rows", len(mi_waits) == 3, f"{mi_waits}")
    run.checks.record("su.distinct_aii",
                      len({w[1] for w in mi_waits}) == 3 and all(w[1] for w in mi_waits),
                      f"{mi_waits}")

    open_tasks = poll(lambda: _mi_open_tasks(dep, sid) or None, 20)
    obs["su_tasks"] = open_tasks
    run.checks.record("su.three_open_tasks", len(open_tasks or []) == 3,
                      f"{open_tasks}")
    run.checks.record("su.task_aii_match_waits",
                      {r[6] for r in (open_tasks or [])}
                      == {w[1] for w in mi_waits},
                      f"tasks={[r[6] for r in (open_tasks or [])]} waits={[w[1] for w in mi_waits]}")

    # Complete two iterations; the third must stay parked, then finish.
    done = set()
    for t in (open_tasks or [])[:2]:
        st, _ = api.claim(token, t[0])
        st, resp = api.complete(token, t[0])
        run.checks.record(f"su.complete_{t[0][:8]}", st == 200, f"HTTP {st} {resp}")
        done.add(t[0])
    time.sleep(1.5)
    mid = _mi_open_tasks(dep, sid)
    obs["su_tasks_after_two"] = mid
    run.checks.record("su.one_task_left",
                      len(mid) == 1 and mid[0][0] not in done, f"{mid}")
    waits_mid = _mi_wait_aiis(su, sid)
    run.checks.record("su.one_wait_left",
                      len([w for w in waits_mid if w[0] == "MIUser"]) == 1,
                      f"{waits_mid}")
    if mid:
        st, _ = api.claim(token, mid[0][0])
        st, resp = api.complete(token, mid[0][0])
        run.checks.record("su.complete_last", st == 200, f"HTTP {st} {resp}")
    sutra_terminal_wait(run, su, sid)
    gone = poll(lambda: not _mi_wait_aiis(su, sid), 10)
    run.checks.record("su.waits_resolved", bool(gone), "no open wait rows")
    seq = su.audit_seq(sid)
    obs["su_audit"] = seq
    run.checks.record("su.enter_x3_left_x1",
                      seq.count("NODE_ENTERED:MIUser") == 3
                      and seq.count("NODE_LEFT:MIUser") == 1, f"{seq}")
    run.observations["observations"] = obs
    fb.cleanup()
    return run.finish()


# ---------------------------------------------------------------- PAR-015
def par015():
    """PAR-015 — parallel MI userTask x3 with completionCondition
    `nrOfCompletedInstances >= 1`: the FIRST real completion exits the MI and
    cancels the two still-parked iterations (Flowable deletes their runtime
    tasks; SutraFlow must cancel them in the same terminal commit)."""
    run = Run("PAR-015", "MI completionCondition early-exit")
    fb, su = Flowable(run.checks), Sutra(run.checks)
    try:
        dep = su.deploy_package(PKG_SRC / "par015-mi-cc")
        fb_fixture(run, fb, "par015-mi-cc.bpmn20.xml")
    except InfraFailure as e:
        run.log(f"INFRA FAIL setup: {e}")
        return run.finish()

    import ht_jwt
    import ht_lib
    api = ht_lib.TaskApi(dep)
    token = ht_jwt.mint("alice", tenant="parity")

    obs = {}
    # ---- Flowable reference ----
    iid_fb = fb.start("par015-mi-cc", {"e2eId": unique_e2e("PAR015FB")})
    keys = poll(lambda: fb.task_keys(iid_fb) or None, 15)
    run.checks.record("fb.three_mi_tasks", keys == ["MIUser"] * 3, f"{keys}")
    tids = [t["id"] for t in fb.tasks(iid_fb)]
    fb.complete(tids[0])
    run.checks.record("fb.ended_after_one", fb.runtime_gone(iid_fb), "404")
    leftover = fb.tasks(iid_fb)
    run.checks.record("fb.no_tasks_left", leftover == [], f"{leftover}")

    # ---- SutraFlow ----
    e2e = unique_e2e("PAR015")
    st, _ = su.post("par15-start", {"e2eId": e2e})
    run.checks.record("su.start_2xx", 200 <= st < 300, f"HTTP {st}")
    sid = poll(lambda: su.instance_by_alias(e2e), 20)
    run.checks.record("su.instance_found", bool(sid), f"iid={sid}")
    if not sid:
        run.observations["observations"] = obs
        fb.cleanup()
        return run.finish()

    waits = poll(lambda: _mi_wait_aiis(su, sid) or None, 20)
    obs["su_waits"] = waits
    mi_waits = [w for w in (waits or []) if w[0] == "MIUser"]
    run.checks.record("su.three_wait_rows", len(mi_waits) == 3, f"{mi_waits}")
    open_tasks = poll(lambda: _mi_open_tasks(dep, sid) or None, 20)
    run.checks.record("su.three_open_tasks", len(open_tasks or []) == 3,
                      f"{open_tasks}")

    if open_tasks and len(open_tasks) == 3:
        t0 = open_tasks[0]
        st, _ = api.claim(token, t0[0])
        st, resp = api.complete(token, t0[0])
        run.checks.record("su.complete_one", st == 200, f"HTTP {st} {resp}")
    sutra_terminal_wait(run, su, sid)
    gone = poll(lambda: not _mi_wait_aiis(su, sid), 10)
    run.checks.record("su.waits_resolved", bool(gone), "no open wait rows")
    # The terminal commit flips the completing task and CANCELS the two parked
    # siblings in the same transaction — no open task may outlive the instance.
    rows = ht_lib.task_rows(dep)
    mine = [r for r in rows if r[5] == sid]
    obs["su_task_rows"] = mine
    run.checks.record("su.one_completed_two_cancelled",
                      sum(1 for r in mine if r[1] == "COMPLETED") == 1
                      and sum(1 for r in mine if r[1] == "CANCELLED") == 2,
                      f"{[(r[0][:8], r[1]) for r in mine]}")
    run.checks.record("su.no_open_tasks",
                      not [r for r in mine if r[1] in ("OPEN", "ASSIGNED")],
                      f"{[(r[0][:8], r[1]) for r in mine]}")
    seq = su.audit_seq(sid)
    obs["su_audit"] = seq
    run.checks.record("su.enter_x3_left_x1",
                      seq.count("NODE_ENTERED:MIUser") == 3
                      and seq.count("NODE_LEFT:MIUser") == 1, f"{seq}")
    run.observations["observations"] = obs
    fb.cleanup()
    return run.finish()


SCENARIOS = {
    "PAR-002": par002, "PAR-003": par003, "PAR-004": par004, "PAR-005": par005,
    "PAR-006": par006, "PAR-007": par007, "PAR-008": par008, "PAR-009": par009,
    "PAR-010": par010, "PAR-011": par011,
    "PAR-012": par012, "PAR-013": par013, "PAR-014": par014, "PAR-015": par015,
}


def main():
    names = sys.argv[1:] or list(SCENARIOS)
    results = {}
    for n in names:
        fn = SCENARIOS.get(n)
        if not fn:
            print(f"unknown scenario {n}", file=sys.stderr)
            return 2
        print(f"\n===== {n} =====", flush=True)
        try:
            results[n] = fn()
        except InfraFailure as e:
            print(f"INFRA FAIL {n}: {e}", file=sys.stderr)
            results[n] = 2
        except Exception as e:  # scenario bug — report, keep going
            import traceback
            traceback.print_exc()
            results[n] = 2
    print("\n===== SUMMARY =====")
    for n, rc in results.items():
        print(f"{n}: {'PASS' if rc == 0 else ('FAIL' if rc == 1 else 'INFRA')}")
    return 0 if all(rc == 0 for rc in results.values()) else 1


if __name__ == "__main__":
    sys.exit(main())

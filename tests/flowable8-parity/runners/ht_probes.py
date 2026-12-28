"""SF03-C acceptance driver — HT01–HT24 against the live engine + PostgreSQL 16.

Multi-identity probes run on REAL RS256 bearer tokens (ht_jwt.py) against the
engine's OIDC task gate — DevOpen cannot express claim races, group candidates,
or tenant isolation. Engine must be running with sutra.admin.oidc.* configured
(see deploy notes / session log).

Coverage map:
  HT01–HT11, HT15–HT18, HT20–HT21, HT24 — live probes in this file.
  HT12 (restart durability)        — manual step, evidence noted in run log.
  HT13/HT14 (tx fault injection)   — PG step-commit tests (sutra-persistence
                                    tests/pg/step.rs) + the stale-version live
                                    check folded into HT07.
  HT19 (V1/V2 version isolation)   — two deployments of the same process id.
  HT22/HT23 (audit outage / crash) — durable-spool design + PG tests; the live
                                    audit DB shares the engine's PG instance so
                                    an independent outage cannot be injected
                                    without taking the engine down too.
"""
import json
import sys
import threading
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from lib_probe import (Run, Sutra, unique_e2e, psql, poll, ENGINE_DB,  # noqa: E402
                       AUDIT_DB, SB, http)
import ht_lib  # noqa: E402
import ht_jwt  # noqa: E402

PKG = Path(__file__).resolve().parents[1] / "sutra-packages"

# Principals — all tokens carry tenant="ht" unless noted (the ht-probe
# deployment's package tenant label). `carol` is a GROUP candidate (finance);
# `dave` is ineligible everywhere.
def T(sub, tenant="ht", groups=()):
    return ht_jwt.mint(sub, tenant=tenant, groups=list(groups))

ANN = T("ann")
ALICE = T("alice")
BOB = T("bob")
CAROL = T("carol", groups=["finance"])
DAVE = T("dave", groups=["other"])
# tenant="other" principals for the ht-probe-b deployment (HT11)
OTTO = T("otto", tenant="other", groups=["finance"])

DEP = {}   # package dir name -> deployment_id
API = {}   # deployment_id -> ht_lib.TaskApi


def deploy_all(run):
    su = Sutra(run.checks)
    for name in ["ht-probe", "ht-probe-b", "ht-loop", "ht-par", "ht-timer"]:
        dep = su.deploy_package(PKG / name)
        DEP[name] = dep
        API[dep] = ht_lib.TaskApi(dep)
        run.log(f"deployed {name} -> {dep}")
    return su


def start(run, su, channel, tag):
    """Start an instance; return (e2eId, instance_id)."""
    e2e = unique_e2e(tag)
    st, resp = su.post(channel, {"e2eId": e2e})
    run.checks.record(f"post_{channel}", 200 <= st < 300, f"HTTP {st}")
    iid = poll(lambda: su.instance_by_alias(e2e), 20)
    run.checks.record(f"instance_{tag}", bool(iid), e2e)
    return e2e, iid


def task_for(dep, iid):
    rows = [r for r in ht_lib.task_rows(dep) if r[5] == iid]
    return rows[-1] if rows else None


def wait_task(run, dep, iid, timeout=20):
    tid = poll(lambda: (task_for(dep, iid) or [None])[0], timeout)
    run.checks.record("task_row_appears", bool(tid), f"iid={iid}")
    return tid


def api_task(api, token, tid):
    st, resp = api.get(token, tid)
    return st, resp


# ============================ scenarios ============================

def ht01(run, su):
    """Start → real OPEN task row + API visibility."""
    e2e, iid = start(run, su, "ht-main", "ht01")
    row = poll(lambda: task_for(DEP["ht-probe"], iid), 20)
    run.checks.record("ht01.row_exists", bool(row), str(row))
    if not row:
        return
    tid, status, assignee, owner, ver, _iid, aii, tenant = row
    run.checks.record("ht01.status_open", status == "OPEN", status)
    run.checks.record("ht01.unassigned", not assignee and not owner,
                      f"assignee={assignee} owner={owner}")
    run.checks.record("ht01.activity_instance_id", ":" in aii, aii)
    run.checks.record("ht01.tenant", tenant == "ht", tenant)
    st, resp = API[DEP["ht-probe"]].list(ANN)
    tasks = (resp or {}).get("tasks", []) if isinstance(resp, dict) else []
    run.checks.record("ht01.api_lists_task",
                      any(t.get("taskId") == tid for t in tasks),
                      f"{len(tasks)} tasks")
    # TASK_CREATED audit projection (SF03-E)
    ev = ht_lib.audit_events(iid, "TASK_CREATED")
    run.checks.record("ht01.task_created_audit", len(ev) >= 1, f"{len(ev)} events")


def ht02(run, su):
    """Candidate user claims."""
    e2e, iid = start(run, su, "ht-main", "ht02")
    tid = wait_task(run, DEP["ht-probe"], iid)
    if not tid:
        return
    st, resp = API[DEP["ht-probe"]].claim(ANN, tid)
    run.checks.record("ht02.claim_2xx", st == 200, f"HTTP {st} {resp}")
    row = ht_lib.task_row(DEP["ht-probe"], tid)
    run.checks.record("ht02.assigned_ann",
                      row and row[1] == "ASSIGNED" and row[2] == "ann",
                      str(row))
    ev = ht_lib.audit_events(iid, "TASK_CLAIMED")
    run.checks.record("ht02.claim_audit", len(ev) >= 1, f"{len(ev)}")


def ht03(run, su):
    """Ineligible user cannot claim (candidate-user miss + group miss)."""
    e2e, iid = start(run, su, "ht-main", "ht03")
    tid = wait_task(run, DEP["ht-probe"], iid)
    if not tid:
        return
    st, _ = API[DEP["ht-probe"]].claim(DAVE, tid)
    run.checks.record("ht03.dave_claim_403", st == 403, f"HTTP {st}")
    row = ht_lib.task_row(DEP["ht-probe"], tid)
    run.checks.record("ht03.still_open", row and row[1] == "OPEN" and not row[2],
                      str(row))
    # Group member CAN claim (carol ∈ finance)
    st2, _ = API[DEP["ht-probe"]].claim(CAROL, tid)
    run.checks.record("ht03.carol_group_claim", st2 == 200, f"HTTP {st2}")
    # ...and completes the instance so later probes are unaffected
    st3, _ = API[DEP["ht-probe"]].complete(CAROL, tid)
    run.checks.record("ht03.carol_complete", st3 == 200, f"HTTP {st3}")


def ht04(run, su):
    """Concurrent claim — exactly one winner."""
    e2e, iid = start(run, su, "ht-main", "ht04")
    tid = wait_task(run, DEP["ht-probe"], iid)
    if not tid:
        return
    api = API[DEP["ht-probe"]]
    results = {}

    def claim(tag, token):
        results[tag] = api.claim(token, tid)[0]

    threads = [threading.Thread(target=claim, args=("ann", ANN)),
               threading.Thread(target=claim, args=("bob", BOB))]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    codes = sorted(results.values())
    run.checks.record("ht04.one_winner",
                      codes == [200, 409], f"{results}")
    row = ht_lib.task_row(DEP["ht-probe"], tid)
    winner = "ann" if results.get("ann") == 200 else "bob"
    run.checks.record("ht04.single_assignee",
                      row and row[1] == "ASSIGNED" and row[2] == winner,
                      f"{results} row={row}")
    # cleanup: winner completes
    st, _ = api.complete(ANN if winner == "ann" else BOB, tid)
    run.checks.record("ht04.cleanup_complete", st == 200, f"HTTP {st}")


def ht0506(run, su):
    """HT05 non-assignee complete denied; HT06 legal complete advances; HT07 repeat denied."""
    e2e, iid = start(run, su, "ht-main", "ht0506")
    tid = wait_task(run, DEP["ht-probe"], iid)
    if not tid:
        return
    api = API[DEP["ht-probe"]]
    st, _ = api.claim(BOB, tid)
    run.checks.record("ht05.bob_claim", st == 200, f"HTTP {st}")
    # carol is an eligible candidate (group) but NOT the assignee
    st, _ = api.complete(CAROL, tid)
    run.checks.record("ht05.non_assignee_complete_403", st == 403, f"HTTP {st}")
    st, _ = api.complete(ALICE, tid)
    run.checks.record("ht05.other_candidate_403", st == 403, f"HTTP {st}")
    row = ht_lib.task_row(DEP["ht-probe"], tid)
    run.checks.record("ht05.still_assigned_bob",
                      row and row[1] == "ASSIGNED" and row[2] == "bob", str(row))
    # HT06: legal complete → token advances → instance terminal
    st, resp = api.complete(BOB, tid)
    run.checks.record("ht06.complete_2xx", st == 200, f"HTTP {st} {resp}")
    ok = ht_lib.wait_for_terminal(run, su, iid)
    run.checks.record("ht06.instance_terminal", ok, "")
    row = ht_lib.task_row(DEP["ht-probe"], tid)
    run.checks.record("ht06.task_completed", row and row[1] == "COMPLETED",
                      str(row))
    ev = ht_lib.audit_events(iid, "TASK_COMPLETED")
    run.checks.record("ht06.completed_audit", len(ev) >= 1, f"{len(ev)}")
    # HT07: repeat complete → conflict, no double-advance
    st, _ = api.complete(BOB, tid)
    run.checks.record("ht07.repeat_complete_409", st == 409, f"HTTP {st}")
    hist_st, hist = api.history(BOB, tid)
    done = [h for h in (hist or {}).get("history", [])
            if h.get("toStatus") == "COMPLETED"] if isinstance(hist, dict) else []
    run.checks.record("ht07.single_completion", len(done) == 1, f"{len(done)}")
    # stale-version fence: a caller replaying the pre-complete version also 409s
    st, _ = api.complete(BOB, tid, version=1)
    run.checks.record("ht07.stale_version_409", st == 409, f"HTTP {st}")


def ht08(run, su):
    """Delegate → delegate resolves back to owner."""
    e2e, iid = start(run, su, "ht-main", "ht08")
    tid = wait_task(run, DEP["ht-probe"], iid)
    if not tid:
        return
    api = API[DEP["ht-probe"]]
    api.claim(ANN, tid)
    st, resp = api.delegate(ANN, tid, "bob")
    run.checks.record("ht08.delegate_2xx", st == 200, f"HTTP {st}")
    row = ht_lib.task_row(DEP["ht-probe"], tid)
    run.checks.record("ht08.delegated_shape",
                      row and row[1] == "ASSIGNED" and row[2] == "bob" and row[3] == "ann",
                      str(row))
    # owner (ann) may NOT complete while delegated — only the delegate works it
    st, _ = api.complete(ANN, tid)
    run.checks.record("ht08.owner_complete_403", st == 403, f"HTTP {st}")
    # delegate cannot resolve (resolve is delegate→owner? check: resolve requires assignee)
    st, _ = api.resolve(BOB, tid)
    run.checks.record("ht08.delegate_resolves", st == 200, f"HTTP {st}")
    row = ht_lib.task_row(DEP["ht-probe"], tid)
    run.checks.record("ht08.back_to_owner",
                      row and row[2] == "ann" and not row[3], str(row))
    ev = ht_lib.audit_events(iid, "TASK_DELEGATED") + \
        ht_lib.audit_events(iid, "TASK_RESOLVED")
    run.checks.record("ht08.audit_events", len(ev) >= 2, f"{len(ev)}")
    api.complete(ANN, tid)  # cleanup


def ht09(run, su):
    """Transfer: previous assignee loses processor rights."""
    e2e, iid = start(run, su, "ht-main", "ht09")
    tid = wait_task(run, DEP["ht-probe"], iid)
    if not tid:
        return
    api = API[DEP["ht-probe"]]
    api.claim(ANN, tid)
    st, _ = api.assign(ANN, tid, "bob")   # processor transfer → owner=ann
    run.checks.record("ht09.transfer_2xx", st == 200, f"HTTP {st}")
    row = ht_lib.task_row(DEP["ht-probe"], tid)
    run.checks.record("ht09.new_assignee_owner",
                      row and row[2] == "bob" and row[3] == "ann", str(row))
    st, _ = api.complete(ANN, tid)
    run.checks.record("ht09.old_assignee_403", st == 403, f"HTTP {st}")
    st, _ = api.delegate(ANN, tid, "carol")
    run.checks.record("ht09.old_assignee_delegate_403", st == 403, f"HTTP {st}")
    st, _ = api.complete(BOB, tid)
    run.checks.record("ht09.new_assignee_completes", st == 200, f"HTTP {st}")


def ht10(run, su):
    """Task-local variables: write/read, isolation across tasks."""
    e2e, iid = start(run, su, "htp-start", "ht10")
    dep = DEP["ht-par"]
    api = API[dep]
    rows = poll(lambda: [r for r in ht_lib.task_rows(dep)
                         if r[5] == iid and r[1] == "OPEN"], 20)
    run.checks.record("ht10.two_tasks", bool(rows) and len(rows) == 2,
                      f"{len(rows) if rows else 0}")
    if not rows or len(rows) != 2:
        return
    # Map task ids to BPMN nodes via the API (TaskA→ann, TaskB→bob per package).
    node_of = {}
    for r in rows:
        st, t = api.get(ANN, r[0])
        if st == 200 and isinstance(t, dict):
            node_of[t.get("nodeId")] = r[0]
    tA, tB = node_of.get("TaskA"), node_of.get("TaskB")
    run.checks.record("ht10.nodes_resolved", bool(tA and tB), str(node_of))
    if not (tA and tB):
        return
    st, resp = api.put_variables(ANN, tA, {"reviewNote": "looks-good", "round": 1})
    run.checks.record("ht10.put_vars", st == 200, f"HTTP {st} {resp}")
    st, resp = api.variables(ANN, tA)
    vars_ = (resp or {}).get("variables", {}) if isinstance(resp, dict) else {}
    run.checks.record("ht10.get_vars",
                      vars_.get("reviewNote") == "looks-good", str(vars_))
    st, resp = api.variables(BOB, tB)
    vars_b = (resp or {}).get("variables", {}) if isinstance(resp, dict) else {}
    run.checks.record("ht10.isolated_from_tB", "reviewNote" not in vars_b,
                      str(vars_b))
    # non-assignee, non-candidate cannot write
    st, _ = api.put_variables(DAVE, tA, {"x": 1})
    run.checks.record("ht10.ineligible_write_403", st == 403, f"HTTP {st}")
    # cleanup
    for tok, tid in ((ANN, tA), (BOB, tB)):
        api.claim(tok, tid)
        api.complete(tok, tid)


def ht11(run, su):
    """Cross-tenant isolation: tenant=ht cannot see/act on tenant=other tasks."""
    e2e, iid = start(run, su, "htb-start", "ht11")
    dep = DEP["ht-probe-b"]
    tid = wait_task(run, dep, iid)
    if not tid:
        return
    row = ht_lib.task_row(dep, tid)
    run.checks.record("ht11.other_tenant_row", row and row[7] == "other", str(row))
    api = API[dep]
    st, _ = api.get(ANN, tid)          # tenant=ht token
    run.checks.record("ht11.cross_tenant_get_404", st == 404, f"HTTP {st}")
    st, _ = api.claim(ANN, tid)
    run.checks.record("ht11.cross_tenant_claim_404", st == 404, f"HTTP {st}")
    st, resp = api.list(ANN)
    tasks = (resp or {}).get("tasks", []) if isinstance(resp, dict) else []
    run.checks.record("ht11.list_hides_other",
                      all(t.get("taskId") != tid for t in tasks),
                      f"{len(tasks)} visible")
    # same-tenant principal works
    st, _ = api.claim(OTTO, tid)
    run.checks.record("ht11.same_tenant_claim", st == 200, f"HTTP {st}")
    st, _ = api.complete(OTTO, tid)
    run.checks.record("ht11.same_tenant_complete", st == 200, f"HTTP {st}")


def ht15(run, su):
    """Instance cancel sweeps open tasks to CANCELLED in the same commit."""
    e2e, iid = start(run, su, "ht-main", "ht15")
    dep = DEP["ht-probe"]
    tid = wait_task(run, dep, iid)
    if not tid:
        return
    API[dep].claim(ANN, tid)
    st, resp = http("POST", f"{SB}/sutra/instances/{iid}/cancel")
    run.checks.record("ht15.cancel_http", st in (200, 202), f"HTTP {st} {resp}")
    ok = poll(lambda: (ht_lib.task_row(dep, tid) or [""] * 8)[1] == "CANCELLED", 20)
    run.checks.record("ht15.task_cancelled", bool(ok),
                      str(ht_lib.task_row(dep, tid)))
    run.checks.record("ht15.instance_terminal", su.terminal(iid), "")
    ev = ht_lib.audit_events(iid, "TASK_CANCELLED")
    run.checks.record("ht15.cancel_audit", len(ev) >= 1, f"{len(ev)}")


def ht16(run, su):
    """Interrupting timer boundary cancels the task and ends the instance."""
    e2e, iid = start(run, su, "htt-start", "ht16")
    dep = DEP["ht-timer"]
    tid = wait_task(run, dep, iid)
    if not tid:
        return
    # boundary PT4S — task must flip CANCELLED and instance terminate via EndLate
    ok = poll(lambda: su.terminal(iid), 30)
    run.checks.record("ht16.instance_terminal", bool(ok), "timer fired")
    row = poll(lambda: ht_lib.task_row(dep, tid), 10)
    run.checks.record("ht16.task_cancelled",
                      row and row[1] == "CANCELLED", str(row))
    ev = ht_lib.audit_events(iid, "TASK_CANCELLED")
    run.checks.record("ht16.cancel_audit", len(ev) >= 1, f"{len(ev)}")


def ht1718(run, su):
    """Re-entry mints a new activity identity; stale task ids cannot complete it."""
    e2e, iid = start(run, su, "htl-start", "ht1718")
    dep = DEP["ht-loop"]
    api = API[dep]
    t1 = wait_task(run, dep, iid)
    if not t1:
        return
    row1 = ht_lib.task_row(dep, t1)
    aii1 = row1[6] if row1 else ""
    API[dep].claim(ANN, t1)
    st, _ = api.complete(ANN, t1)
    run.checks.record("ht17.first_complete", st == 200, f"HTTP {st}")
    # WaitGate is a channel-driven userTask — advance via message
    poll(lambda: "WaitGate" in su.wait_node_ids(iid), 20)
    st, _ = su.post("htl-wait", {"e2eId": e2e})
    run.checks.record("ht17.gate_message", 200 <= st < 300, f"HTTP {st}")
    t2 = poll(lambda: [r[0] for r in ht_lib.task_rows(dep)
                       if r[5] == iid and r[1] == "OPEN"], 20)
    run.checks.record("ht17.second_task", bool(t2), str(t2))
    if not t2:
        return
    row2 = ht_lib.task_row(dep, t2[0])
    run.checks.record("ht17.new_activity_identity",
                      row2 and row2[6] != aii1 and row2[6].startswith(iid),
                      f"{aii1} -> {row2[6] if row2 else '?'}")
    # HT18: the completed first task rejects further completes
    st, _ = api.complete(ANN, t1)
    run.checks.record("ht18.stale_task_409", st == 409, f"HTTP {st}")
    # and the new task completes normally once claimed
    API[dep].claim(ANN, t2[0])
    st, _ = api.complete(ANN, t2[0])
    run.checks.record("ht18.new_task_completes", st == 200, f"HTTP {st}")


def ht19(run, su):
    """V1/V2 of the same process id: instances pinned to their own deployment."""
    # ht-probe-b doubles as the "other version" stand-in only if we deploy a v2 —
    # build a real v2 package (same process id, version 2.0.0, own channel).
    import shutil, subprocess, tempfile
    src = PKG / "ht-probe"
    v2 = Path(tempfile.mkdtemp(prefix="ht-v2-")) / "ht-probe-v2"
    shutil.copytree(src, v2)
    (v2 / "package.yaml").write_text(
        (v2 / "package.yaml").read_text().replace('"version": "1.0.0"',
                                                  '"version": "2.0.0"'))
    (v2 / "channels.yaml").write_text(
        (v2 / "channels.yaml").read_text().replace("ht-main", "ht-main-v2"))
    (v2 / "bpmn" / "ht-probe.bpmn").write_text(
        (v2 / "bpmn" / "ht-probe.bpmn").read_text().replace("ht-main", "ht-main-v2"))
    dep2 = su.deploy_package(v2)
    DEP["ht-probe-v2"] = dep2
    API[dep2] = ht_lib.TaskApi(dep2)
    run.log(f"deployed ht-probe-v2 -> {dep2}")
    # v1 instance still parked from earlier probes may exist; start fresh on both
    e1, i1 = start(run, su, "ht-main", "ht19v1")
    e2, i2 = start(run, su, "ht-main-v2", "ht19v2")
    t1 = wait_task(run, DEP["ht-probe"], i1)
    t2 = wait_task(run, dep2, i2)
    if not (t1 and t2):
        return
    r1 = ht_lib.task_row(DEP["ht-probe"], t1)
    r2 = ht_lib.task_row(dep2, t2)
    run.checks.record("ht19.distinct_deployments", DEP["ht-probe"] != dep2,
                      f"{DEP['ht-probe']} vs {dep2}")
    run.checks.record("ht19.v1_row", bool(r1), str(r1))
    run.checks.record("ht19.v2_row", bool(r2), str(r2))
    # each task is only visible/completable through its own deployment scope
    st, _ = API[dep2].get(ANN, t1)
    run.checks.record("ht19.cross_dep_get_404", st == 404, f"HTTP {st}")
    API[DEP["ht-probe"]].claim(ANN, t1)
    API[dep2].claim(ANN, t2)
    st1, _ = API[DEP["ht-probe"]].complete(ANN, t1)
    st2, _ = API[dep2].complete(ANN, t2)
    run.checks.record("ht19.both_complete", st1 == 200 and st2 == 200,
                      f"v1={st1} v2={st2}")


def ht2021(run, su):
    """Channel-driven userTask coexists; managed task has no message bypass."""
    # ht-loop WaitGate completed via channel in ht1718 — assert no task row was
    # minted for it and no MESSAGE wait exists on the managed Review node.
    e2e, iid = start(run, su, "htl-start", "ht2021")
    dep = DEP["ht-loop"]
    t1 = wait_task(run, dep, iid)
    if not t1:
        return
    waits = su.wait_rows(iid)
    managed_waits = [w for w in waits if w.split("|")[0] == "Review"]
    # The managed node DOES carry a bookkeeping MESSAGE wait row — but it has no
    # <q:source>, so it subscribes to NO channel and no inbound message can resolve
    # it (HT21 is proven by the bypass attempts below, not by row shape).
    run.checks.record("ht21.managed_wait_bookkeeping",
                      all(w.split("|")[2] == "MESSAGE" for w in managed_waits),
                      str(waits))
    # HT21 bypass attempts while parked at the MANAGED Review node: channel
    # messages must not resolve its bookkeeping wait or mint a second instance.
    st, _ = su.post("htl-wait", {"e2eId": e2e})
    run.checks.record("ht21.gate_channel_on_review", True,
                      f"post htl-wait -> HTTP {st}")
    time.sleep(1.5)
    row = ht_lib.task_row(dep, t1)
    run.checks.record("ht21.task_survives_gate_post",
                      row and row[1] in ("OPEN", "ASSIGNED"), str(row))
    st, _ = su.post("htl-start", {"e2eId": e2e})
    time.sleep(1.0)
    row = ht_lib.task_row(dep, t1)
    run.checks.record("ht21.start_channel_no_bypass",
                      row and row[1] in ("OPEN", "ASSIGNED"),
                      f"HTTP {st} row={row}")
    # HT20: complete Review → WaitGate (channel-driven userTask) parks.
    API[dep].claim(ANN, t1)
    API[dep].complete(ANN, t1)
    poll(lambda: "WaitGate" in su.wait_node_ids(iid), 20)
    gate_rows = [r for r in su.wait_rows(iid) if r.startswith("WaitGate|")]
    run.checks.record("ht20.gate_is_message_wait",
                      any(r.split("|")[2] == "MESSAGE" for r in gate_rows),
                      str(gate_rows))
    task_rows = ht_lib.task_rows(dep)
    gate_tasks = [r for r in task_rows if r[5] == iid and r[3] == "WaitGate"]
    run.checks.record("ht20.gate_mints_no_task", len(gate_tasks) == 0,
                      str(gate_tasks))
    st, _ = su.post("htl-wait", {"e2eId": e2e})
    run.checks.record("ht20.gate_completes_via_channel",
                      200 <= st < 300, f"HTTP {st}")
    # loop back to Review → a NEW managed task appears (t2) — complete to end
    t2 = poll(lambda: [r[0] for r in ht_lib.task_rows(dep)
                       if r[5] == iid and r[1] == "OPEN"], 20)
    run.checks.record("ht20.loop_returns_to_task", bool(t2), str(t2))
    if t2:
        API[dep].claim(ANN, t2[0])
        API[dep].complete(ANN, t2[0])
        poll(lambda: su.terminal(iid), 20)


def ht24(run, su):
    """Pagination + permission filtering on the task list."""
    dep = DEP["ht-probe"]
    api = API[dep]
    iids = []
    for i in range(5):
        _, iid = start(run, su, "ht-main", f"ht24-{i}")
        iids.append(iid)
    poll(lambda: len([r for r in ht_lib.task_rows(dep)
                      if r[1] == "OPEN"]) >= 5, 30)
    st, p1 = api.list(ANN, status="todo", limit=2, offset=0)
    st, p2 = api.list(ANN, status="todo", limit=2, offset=2)
    st, p3 = api.list(ANN, status="todo", limit=2, offset=4)
    t1 = (p1 or {}).get("tasks", [])
    t2 = (p2 or {}).get("tasks", [])
    t3 = (p3 or {}).get("tasks", [])
    ids = [t["taskId"] for t in t1 + t2 + t3]
    run.checks.record("ht24.pages_disjoint", len(ids) == len(set(ids)),
                      f"{len(ids)} ids")
    run.checks.record("ht24.total_reported",
                      (p1 or {}).get("total", 0) >= 5, str((p1 or {}).get("total")))
    # permission: dave (ineligible, right tenant) sees tasks in todo list —
    # listing is tenant-scoped not candidate-scoped; but view=candidates filters.
    st, mine = api.list(DAVE, status="todo", view="candidates")
    cand = (mine or {}).get("tasks", []) if isinstance(mine, dict) else []
    run.checks.record("ht24.candidates_view_empty_for_dave", len(cand) == 0,
                      f"{len(cand)}")
    st, carol = api.list(CAROL, status="todo", view="candidates")
    candc = (carol or {}).get("tasks", []) if isinstance(carol, dict) else []
    run.checks.record("ht24.candidates_view_for_carol", len(candc) >= 1,
                      f"{len(candc)}")
    # cleanup: complete all open tasks on this deployment's probe instances
    for iid in iids:
        row = task_for(dep, iid)
        if row and row[1] == "OPEN":
            API[dep].claim(ANN, row[0])
            API[dep].complete(ANN, row[0])


SCENARIOS = [
    ("HT01", "task created on start", ht01),
    ("HT02", "candidate claim", ht02),
    ("HT03", "ineligible claim denied / group claim", ht03),
    ("HT04", "concurrent claim single winner", ht04),
    ("HT05-07", "non-assignee denied / complete / repeat denied", ht0506),
    ("HT08", "delegate + resolve", ht08),
    ("HT09", "transfer revokes old assignee", ht09),
    ("HT10", "task-local variables", ht10),
    ("HT11", "cross-tenant isolation", ht11),
    ("HT15", "cancel sweeps tasks", ht15),
    ("HT16", "timer boundary task consistency", ht16),
    ("HT17-18", "re-entry identity + stale task", ht1718),
    ("HT19", "V1/V2 version isolation", ht19),
    ("HT20-21", "channel userTask coexistence + no bypass", ht2021),
    ("HT24", "pagination + permission", ht24),
]


def main():
    only = set(sys.argv[1:])
    results = {}
    for sid, title, fn in SCENARIOS:
        if only and not any(sid.startswith(o) or o in sid for o in only):
            continue
        run = Run(sid, title)
        run.log(f"=== {sid}: {title} ===")
        try:
            su = Sutra(run.checks)
            fn(run, su)
        except Exception as e:
            run.log(f"SCENARIO ERROR: {e!r}")
            run.checks.record("scenario_completed", False, repr(e))
        rc = run.finish()
        results[sid] = rc
    failed = [k for k, v in results.items() if v]
    print(f"\n==== HT driver: {len(results) - len(failed)}/{len(results)} scenarios PASS ====")
    if failed:
        print("FAILED:", ", ".join(failed))
    return 1 if failed else 0


if __name__ == "__main__":
    # Deploy once up-front so scenarios share deployments.
    boot = Run("HT00", "deploy packages")
    try:
        deploy_all(boot)
    except Exception as e:
        boot.log(f"deploy failed: {e!r}")
        boot.checks.record("deploy", False, repr(e))
    sys.exit(boot.finish() or main())

#!/bin/bash
# PAR-001 dual-engine driver. Requires:
#   - flowable/flowable-rest:8.0.0 container `flowable-parity` on :18081
#     (rest-admin:test) — reference engine, H2-backed.
#   - sutra-engine on :18080 with the approval-hold package deployed
#     (deploy/sutraflow-dev compose; engine state on PostgreSQL 16 :15432,
#     audit on the independent sutra_audit database).
#
# Emits normalized observations + per-assertion results to
# evidence/par001-<run-id>.json and a run log to evidence/par001-<run-id>.log.
#
# Exit codes: 0 = every assertion passed; 1 = at least one assertion failed;
# 2 = infrastructure/transport failure (run invalid, nothing asserted).
#
# The driver body is Python 3 (stdlib only): the assertion surface (HTTP
# status handling, JSON parsing, psql polling) is not reliably expressible in
# POSIX shell. This file remains the stable entry point.
set -euo pipefail
cd "$(dirname "$0")/.."
exec python3 - "$@" <<'PY'
import json
import subprocess
import sys
import time
import urllib.error
import urllib.request
import uuid
from datetime import datetime, timezone
from pathlib import Path

# `python3 -` has no __file__; the bash wrapper already cd'd to tests/flowable8-parity.
ROOT = Path.cwd()
EVIDENCE = ROOT / "evidence"
EVIDENCE.mkdir(exist_ok=True)

FB = "http://127.0.0.1:18081/flowable-rest/service"
SB = "http://127.0.0.1:18080"
FB_AUTH = ("rest-admin", "test")
PG_CONTAINER = "sutraflow-postgres"
PG_USER = "sutraflow"
ENGINE_DB = "sutra"
AUDIT_DB = "sutra_audit"
API_KEY = "approval-demo-key"
FIXTURE = ROOT / "fixtures" / "par001-approval.bpmn20.xml"

RUN_ID = "par001-" + datetime.now(timezone.utc).strftime("%Y%m%d-%H%M%S") + "-" + uuid.uuid4().hex[:8]
E2E_FB = "PAR001-" + RUN_ID
E2E_SUTRA = E2E_FB + "-S"

LOG_PATH = EVIDENCE / f"{RUN_ID}.log"
JSON_PATH = EVIDENCE / f"{RUN_ID}.json"
_log_file = LOG_PATH.open("w")


def log(msg: str) -> None:
    line = f"[{datetime.now(timezone.utc).isoformat(timespec='seconds')}] {msg}"
    print(line, flush=True)
    _log_file.write(line + "\n")
    _log_file.flush()


class InfraFailure(Exception):
    pass


CHECKS = []  # (name, status, detail)


def record(name: str, ok: bool, detail: str) -> None:
    CHECKS.append({"name": name, "status": "PASS" if ok else "FAIL", "detail": detail})
    log(f"{'PASS' if ok else 'FAIL'} {name}: {detail}")


def http(method: str, url: str, *, auth=None, headers=None, data=None, files=None):
    """One HTTP call. Returns (status, parsed_json_or_text). Raises InfraFailure
    on transport errors; unexpected status is returned, not raised, so callers
    can assert on it."""
    if files is not None:
        # multipart via curl (stdlib has no multipart client)
        cmd = ["curl", "-sS", "-o", "-", "-w", "\n%{http_code}", "-X", method, url]
        if auth:
            cmd += ["-u", f"{auth[0]}:{auth[1]}"]
        for k, v in (headers or {}).items():
            cmd += ["-H", f"{k}: {v}"]
        for path, field in files or []:
            cmd += ["-F", f"{field}=@{path}"]
        proc = subprocess.run(cmd, capture_output=True, text=True, timeout=60)
        if proc.returncode != 0:
            raise InfraFailure(f"curl transport failure {method} {url}: {proc.stderr.strip()}")
        out = proc.stdout
        body, _, code = out.rpartition("\n")
        status = int(code.strip())
    else:
        req = urllib.request.Request(url, method=method)
        if auth:
            import base64
            req.add_header("Authorization", "Basic " + base64.b64encode(
                f"{auth[0]}:{auth[1]}".encode()).decode())
        for k, v in (headers or {}).items():
            req.add_header(k, v)
        payload = None
        if data is not None:
            payload = json.dumps(data).encode()
            req.add_header("Content-Type", "application/json")
        try:
            with urllib.request.urlopen(req, data=payload, timeout=60) as resp:
                status = resp.status
                raw = resp.read()
        except urllib.error.HTTPError as e:
            status = e.code
            raw = e.read()
        except Exception as e:
            raise InfraFailure(f"HTTP transport failure {method} {url}: {e}")
        body = raw.decode("utf-8", "replace")

    parsed = None
    if body:
        try:
            parsed = json.loads(body)
        except json.JSONDecodeError:
            parsed = body
    return status, parsed


def psql(db: str, sql: str):
    proc = subprocess.run(
        ["docker", "exec", PG_CONTAINER, "psql", "-U", PG_USER, "-d", db, "-Atc", sql],
        capture_output=True, text=True, timeout=60)
    if proc.returncode != 0:
        raise InfraFailure(f"psql {db} failed: {proc.stderr.strip()}")
    return proc.stdout.strip()


def poll(predicate, timeout_s: float, interval_s: float = 0.5):
    deadline = time.monotonic() + timeout_s
    while True:
        value = predicate()
        if value:
            return value
        if time.monotonic() >= deadline:
            return None
        time.sleep(interval_s)


def main() -> int:
    observations = {"run_id": RUN_ID, "e2e_flowable": E2E_FB, "e2e_sutra": E2E_SUTRA,
                    "flowable_base": FB, "sutra_base": SB,
                    "flowable_store": "H2 (flowable-rest:8.0.0 default)",
                    "sutra_store": "PostgreSQL 16 (sutraflow-postgres:15432)"}

    # ---------- preflight ----------
    for name, url in (("flowable", f"{FB}/repository/deployments"),
                      ("sutra", f"{SB}/sutra/health/live")):
        try:
            code, _ = http("GET", url, auth=FB_AUTH if name == "flowable" else None)
        except InfraFailure as e:
            log(f"INFRA FAIL preflight {name}: {e}")
            return 2
        record(f"preflight.{name}_reachable", code == 200, f"GET -> HTTP {code}")
    if FIXTURE.exists() is False:
        log(f"INFRA FAIL fixture missing: {FIXTURE}")
        return 2

    # ================= Flowable 8.0.0 (H2) =================
    fb = {}
    dep_id = None
    try:
        status, dep = http("POST", f"{FB}/repository/deployments", auth=FB_AUTH,
                           files=[(str(FIXTURE), "file")])
        record("flowable.deploy_http", status in (200, 201), f"HTTP {status}")
        dep_id = dep.get("id") if isinstance(dep, dict) else None
        fb["deployment_id"] = dep_id

        status, inst = http("POST", f"{FB}/runtime/process-instances", auth=FB_AUTH,
                            data={"processDefinitionKey": "par001-approval",
                                  "businessKey": E2E_FB})
        record("flowable.start_http", status in (200, 201), f"HTTP {status}")
        iid = inst.get("id") if isinstance(inst, dict) else None
        fb["process_instance_id"] = iid

        status, tasks = http("GET", f"{FB}/runtime/tasks?processInstanceId={iid}",
                             auth=FB_AUTH)
        task_list = tasks.get("data", []) if isinstance(tasks, dict) else []
        fb["tasks_at_wait"] = [
            {"id": t.get("id"), "taskDefinitionKey": t.get("taskDefinitionKey"),
             "name": t.get("name")} for t in task_list]
        record("flowable.wait_single_task", status == 200 and len(task_list) == 1,
               f"HTTP {status}, {len(task_list)} task(s)")
        wait_key = task_list[0].get("taskDefinitionKey") if task_list else None
        record("flowable.wait_node_is_approve", wait_key == "approve",
               f"taskDefinitionKey={wait_key!r} (expected 'approve')")
        tid = task_list[0].get("id") if task_list else None

        status, _ = http("POST", f"{FB}/runtime/tasks/{tid}", auth=FB_AUTH,
                         data={"action": "complete"})
        record("flowable.complete_http", status == 200, f"HTTP {status}")

        # runtime exit: instance must be gone from the runtime API
        def runtime_status():
            code, _ = http("GET", f"{FB}/runtime/process-instances/{iid}", auth=FB_AUTH)
            return code
        gone = poll(lambda: runtime_status() == 404, timeout_s=15)
        code = 404 if gone else runtime_status()
        record("flowable.exited_runtime", code == 404,
               f"GET runtime/process-instances -> HTTP {code} (expected 404)")

        # history: completed, ended at `end`, approve activity has endTime
        def hist_ready():
            code, h = http("GET", f"{FB}/history/historic-process-instances/{iid}",
                           auth=FB_AUTH)
            if isinstance(h, dict) and h.get("endTime"):
                return h
            return None
        hist = poll(hist_ready, timeout_s=15)
        record("flowable.history_completed",
               isinstance(hist, dict) and hist.get("state") == "completed",
               f"state={hist.get('state') if isinstance(hist, dict) else hist!r}")
        record("flowable.history_end_node",
               isinstance(hist, dict) and hist.get("endActivityId") == "end",
               f"endActivityId={hist.get('endActivityId') if isinstance(hist, dict) else None!r}")

        code, acts = http("GET",
                          f"{FB}/history/historic-activity-instances?processInstanceId={iid}&size=200",
                          auth=FB_AUTH)
        act_list = acts.get("data", []) if isinstance(acts, dict) else []
        approve = [a for a in act_list if a.get("activityId") == "approve"]
        record("flowable.history_approve_executed",
               code == 200 and len(approve) == 1 and bool(approve[0].get("endTime")),
               f"HTTP {code}, approve endTime={approve[0].get('endTime') if approve else None!r}")
        fb["historic"] = {"state": hist.get("state") if isinstance(hist, dict) else None,
                          "endActivityId": hist.get("endActivityId") if isinstance(hist, dict) else None,
                          "endTime": hist.get("endTime") if isinstance(hist, dict) else None}
    except InfraFailure as e:
        log(f"INFRA FAIL flowable side: {e}")
        return 2
    finally:
        if dep_id:
            code, _ = http("DELETE", f"{FB}/repository/deployments/{dep_id}?cascade=true",
                           auth=FB_AUTH)
            log(f"flowable deployment {dep_id} cascade delete -> HTTP {code}")
            fb["deployment_cleanup_http"] = code
    observations["flowable8"] = fb

    # ================= SutraFlow (PostgreSQL 16) =================
    sutra = {}
    sid = None
    try:
        status, resp = http("POST", f"{SB}/channels/approval-request",
                            headers={"Content-Type": "application/json",
                                     "X-Api-Key": API_KEY},
                            data={"ApprovalRequest": {"E2EId": E2E_SUTRA, "Amount": "1.00"}})
        record("sutra.request_http_2xx", 200 <= status < 300, f"HTTP {status}")

        def find_instance():
            return psql(ENGINE_DB,
                        "SELECT instance_id FROM alias_index "
                        f"WHERE alias_value='{E2E_SUTRA}' AND live") or None
        sid = poll(find_instance, timeout_s=20)
        record("sutra.instance_registered", bool(sid), f"instance_id={sid}")
        sutra["instance_id"] = sid

        def wait_row():
            return psql(ENGINE_DB,
                        "SELECT node_id||'|'||process_id||'|'||status||'|'||kind "
                        f"FROM waiting_event WHERE instance_id='{sid}' "
                        "ORDER BY created_at DESC LIMIT 1") or None
        row = poll(wait_row, timeout_s=20)
        record("sutra.wait_row", row == "UserTask_AwaitDecision|approval-hold|WAITING|MESSAGE",
               f"waiting_event={row!r}")

        status, _ = http("POST", f"{SB}/channels/approval-decision",
                         headers={"Content-Type": "application/json",
                                  "X-Api-Key": API_KEY},
                         data={"ApprovalDecision": {"E2EId": E2E_SUTRA,
                                                    "Decision": "APPROVE"}})
        record("sutra.decision_http_2xx", 200 <= status < 300, f"HTTP {status}")

        def terminal():
            v = psql(ENGINE_DB,
                     "SELECT terminal_at IS NOT NULL FROM instance_state "
                     f"WHERE instance_id='{sid}'")
            return v == "t"
        ok = poll(terminal, timeout_s=20)
        record("sutra.terminal_at_set", bool(ok), "instance_state.terminal_at NOT NULL")

        waiting_left = psql(ENGINE_DB,
                            "SELECT count(*) FROM waiting_event "
                            f"WHERE instance_id='{sid}' AND status='WAITING'")
        record("sutra.waiting_records_cleaned", waiting_left == "0",
               f"WAITING rows remaining={waiting_left}")

        alias_live = psql(ENGINE_DB,
                          "SELECT live FROM alias_index "
                          f"WHERE instance_id='{sid}' AND alias_value='{E2E_SUTRA}'")
        record("sutra.alias_retired", alias_live == "f",
               f"alias_index.live={alias_live!r} (expected 'f')")

        hist_rows = psql(AUDIT_DB,
                         "SELECT event_type||'|'||coalesce(node_id,'') "
                         f"FROM audit_event WHERE instance_id='{sid}' ORDER BY seq")
        hist_seq = []
        for e in hist_rows.splitlines():
            et, _, node = e.partition("|")
            hist_seq.append(et + (f":{node}" if node else ""))
        sutra["audit_history"] = hist_seq
        required = ["INSTANCE_STARTED",
                    "NODE_ENTERED:UserTask_AwaitDecision",
                    "INSTANCE_SUSPENDED",
                    "INSTANCE_RESUMED",
                    "NODE_LEFT:UserTask_AwaitDecision",
                    "INSTANCE_COMPLETED"]
        missing = [r for r in required if r not in hist_seq]
        record("sutra.audit_history_complete", not missing,
               f"missing={missing} seq={hist_seq}")
        ordered = all(hist_seq.index(r) < hist_seq.index("INSTANCE_COMPLETED")
                      for r in required[:-1]) if "INSTANCE_COMPLETED" in hist_seq else False
        record("sutra.audit_history_ordered", ordered,
               "required events precede INSTANCE_COMPLETED in seq order")
    except InfraFailure as e:
        log(f"INFRA FAIL sutra side: {e}")
        return 2
    observations["sutraflow"] = sutra
    observations["checks"] = CHECKS
    observations["result"] = "PASS" if all(c["status"] == "PASS" for c in CHECKS) else "FAIL"

    JSON_PATH.write_text(json.dumps(observations, indent=2) + "\n")
    log(f"wrote {JSON_PATH}")
    log(f"wrote {LOG_PATH}")
    log(f"PAR-001 result: {observations['result']} ({sum(c['status']=='PASS' for c in CHECKS)}/{len(CHECKS)} checks)")
    return 0 if observations["result"] == "PASS" else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except InfraFailure as e:
        log(f"INFRA FAIL: {e}")
        sys.exit(2)
    finally:
        _log_file.close()
PY

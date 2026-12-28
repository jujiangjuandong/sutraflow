#!/usr/bin/env python3
"""Restart-mid-MI check: park a sequential MI userTask at iteration 1, kill the
engine, restart it, then complete iteration 1 — the snapshot must carry the
MiRecord (per-iteration aiis + scoped vars) and the sutra.tenant anchor."""
import signal
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from lib_probe import (ROOT, Sutra, Run, InfraFailure, http, psql, poll,
                       unique_e2e, ENGINE_DB, AUDIT_DB, SB)
import ht_jwt
import ht_lib

PKG_SRC = ROOT / "sutra-packages" / "par013-mi-user-seq"


def mi_wait_aiis(iid):
    out = psql(ENGINE_DB,
               "SELECT node_id||'|'||activity_instance_id FROM waiting_event "
               f"WHERE instance_id='{iid}' AND status='WAITING' ORDER BY node_id")
    return [tuple(l.split("|")) for l in out.splitlines() if l] if out else []


def open_tasks(dep, iid):
    return [r for r in ht_lib.task_rows(dep)
            if r[5] == iid and r[1] in ("OPEN", "ASSIGNED")]


def engine_pid():
    out = subprocess.run(["pgrep", "-f", "target/debug/sutra-engine"],
                         capture_output=True, text=True).stdout.split()
    return int(out[0]) if out else None


def wait_engine(timeout=30):
    ok = poll(lambda: http("GET", f"{SB}/sutra/health/live")[0] == 200, timeout)
    if not ok:
        raise InfraFailure("engine did not come back")


def main():
    run = Run("RESTART-MI", "engine restart mid sequential MI")
    su = Sutra(run.checks)
    try:
        dep = su.deploy_package(PKG_SRC)
    except InfraFailure as e:
        run.log(f"INFRA FAIL deploy: {e}")
        return run.finish()

    api = ht_lib.TaskApi(dep)
    token = ht_jwt.mint("alice", tenant="parity")

    e2e = unique_e2e("RSTMI")
    st, _ = su.post("par13-start", {"e2eId": e2e})
    run.checks.record("su.start_2xx", 200 <= st < 300, f"HTTP {st}")
    sid = poll(lambda: su.instance_by_alias(e2e), 20)
    run.checks.record("su.instance_found", bool(sid), f"iid={sid}")
    if not sid:
        return run.finish()

    tasks = poll(lambda: open_tasks(dep, sid) or None, 20)
    run.checks.record("su.iter0_task", len(tasks or []) == 1, f"{tasks}")
    if not tasks:
        return run.finish()
    t0 = tasks[0]
    st, _ = api.claim(token, t0[0])
    st, resp = api.complete(token, t0[0])
    run.checks.record("su.complete_iter0", st == 200, f"HTTP {st} {resp}")

    # Iteration 1 parked: one wait under a NEW aii, one OPEN task.
    waits = poll(lambda: mi_wait_aiis(sid) or None, 15)
    mi = [w for w in (waits or []) if w[0] == "MIUser"]
    run.checks.record("su.iter1_parked", len(mi) == 1, f"{mi}")
    aii1 = mi[0][1] if mi else None
    tasks1 = poll(lambda: open_tasks(dep, sid) or None, 15)
    run.checks.record("su.iter1_task_tenant",
                      len(tasks1 or []) == 1 and tasks1[0][7] == "parity",
                      f"{tasks1}")
    if not (mi and tasks1):
        return run.finish()

    # --- kill + restart the engine ---
    pid = engine_pid()
    run.checks.record("engine.pid", pid is not None, f"pid={pid}")
    if pid:
        os_kill(pid)
        time.sleep(1)
    env = engine_env()
    log = open("/tmp/sutra-engine.log", "ab")
    proc = subprocess.Popen(
        [str(ROOT.parents[1] / "rust/target/debug/sutra-engine")],
        env=env, stdout=log, stderr=subprocess.STDOUT,
        cwd=str(ROOT.parents[1]), start_new_session=True)
    run.log(f"engine restarted pid={proc.pid}")
    wait_engine()
    run.checks.record("engine.back", True, "health live")

    # After restart the parked iteration must still be completable.
    tasks2 = poll(lambda: open_tasks(dep, sid) or None, 20)
    run.checks.record("su.iter1_task_after_restart",
                      len(tasks2 or []) == 1
                      and tasks2[0][6] == aii1
                      and tasks2[0][7] == "parity",
                      f"{tasks2} vs aii1={aii1}")
    if tasks2:
        t1 = tasks2[0]
        st, _ = api.claim(token, t1[0])
        st, resp = api.complete(token, t1[0])
        run.checks.record("su.complete_iter1_after_restart", st == 200,
                          f"HTTP {st} {resp}")
    ok = poll(lambda: su.terminal(sid), 25)
    run.checks.record("su.terminal_after_restart", bool(ok), "")
    waits_end = mi_wait_aiis(sid)
    run.checks.record("su.no_waits_left", not waits_end, f"{waits_end}")
    seq = su.audit_seq(sid)
    run.checks.record("su.node_left_once",
                      seq.count("NODE_LEFT:MIUser") == 1, f"{seq}")
    return run.finish()


def os_kill(pid):
    import os
    os.kill(pid, signal.SIGTERM)
    for _ in range(50):
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return
        time.sleep(0.1)
    os.kill(pid, signal.SIGKILL)


def engine_env():
    env = dict(**__import__("os").environ)
    env.update({
        "SUTRA_DATASOURCE_URL": "postgres://sutraflow_app:sutraflow-dev-only@127.0.0.1:15432/sutra",
        "SUTRA_DATASOURCE_USERNAME": "sutraflow_app",
        "SUTRA_DATASOURCE_PASSWORD": "sutraflow-dev-only",
        "SUTRA_AUDIT_SQL_URL": "postgres://sutraflow_app:sutraflow-dev-only@127.0.0.1:15432/sutra_audit",
        "SUTRA_AUDIT_SQL_USERNAME": "sutraflow_app",
        "SUTRA_AUDIT_SQL_PASSWORD": "sutraflow-dev-only",
        "SUTRA_AUDIT_SPOOL_DIR": "/tmp/sutra-audit-spool",
        "SUTRA_DEPLOYMENTS_DIR": str(ROOT.parents[1] / "deploy/sutraflow-dev/packages"),
        "SUTRA_HTTP_PORT": "18080",
        "SUTRA_ADMIN_OIDC_ISSUER": "https://ht-probe.invalid",
        "SUTRA_ADMIN_OIDC_AUDIENCE": "sutra-ht",
        "SUTRA_ADMIN_OIDC_JWKS": Path("/tmp/ht-jwks.json").read_text(),
    })
    return env


if __name__ == "__main__":
    main()

"""HT probe helpers — the managed human-task API client + DB assertions.

Wraps lib_probe's http/psql/poll/Run. Every call carries a real RS256 bearer
token minted by ht_jwt (the engine must run with sutra.admin.oidc.* configured;
DevOpen is NOT sufficient for the multi-identity probes).
"""
import json
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from lib_probe import http, psql, poll, unique_e2e, ENGINE_DB, AUDIT_DB, SB, Sutra  # noqa: E402
import ht_jwt  # noqa: E402

DEP_DEP = None  # set per-run by deploy()


class TaskApi:
    """Bearer-authenticated client for /deployments/{dep}/tasks/*."""

    def __init__(self, deployment_id):
        self.dep = deployment_id
        self.base = f"{SB}/deployments/{deployment_id}/tasks"

    def _headers(self, token):
        return {"Authorization": f"Bearer {token}"}

    def call(self, method, path, token, body=None):
        status, resp = http(method, f"{self.base}{path}",
                            headers=self._headers(token), data=body)
        return status, resp

    # ---- reads ----
    def list(self, token, **params):
        q = "&".join(f"{k}={v}" for k, v in params.items() if v is not None)
        url = f"{self.base}?{q}" if q else self.base
        return http("GET", url, headers=self._headers(token))

    def get(self, token, task_id):
        return self.call("GET", f"/{task_id}", token)

    def history(self, token, task_id):
        return self.call("GET", f"/{task_id}/history", token)

    def variables(self, token, task_id):
        return self.call("GET", f"/{task_id}/variables", token)

    def put_variables(self, token, task_id, variables):
        return self.call("PUT", f"/{task_id}/variables", token,
                         {"variables": variables})

    def comment(self, token, task_id, body):
        return self.call("POST", f"/{task_id}/comments", token, {"body": body})

    def link(self, token, task_id, kind, value):
        return self.call("POST", f"/{task_id}/identity-links", token,
                         {"kind": kind, "value": value})

    # ---- transitions ----
    def claim(self, token, task_id):
        return self.call("POST", f"/{task_id}/claim", token)

    def unclaim(self, token, task_id):
        return self.call("POST", f"/{task_id}/unclaim", token)

    def assign(self, token, task_id, assignee):
        return self.call("POST", f"/{task_id}/assign", token,
                         {"assignee": assignee})

    def delegate(self, token, task_id, assignee):
        return self.call("POST", f"/{task_id}/delegate", token,
                         {"assignee": assignee})

    def resolve(self, token, task_id):
        return self.call("POST", f"/{task_id}/resolve", token)

    def complete(self, token, task_id, version=None):
        body = {} if version is None else {"version": version}
        return self.call("POST", f"/{task_id}/complete", token, body)


def admin_call(method, path, token, body=None):
    return http(method, f"{SB}{path}",
                headers={"Authorization": f"Bearer {token}"}, data=body)


# ---- DB assertions (engine + audit, superuser read) ----

def task_rows(dep=None):
    where = f"WHERE deployment_id='{dep}'" if dep else ""
    out = psql(ENGINE_DB,
               "SELECT task_id||'|'||status||'|'||coalesce(assignee,'')||'|'||"
               "coalesce(owner,'')||'|'||version||'|'||instance_id||'|'||"
               "activity_instance_id||'|'||tenant_id FROM human_task " + where +
               " ORDER BY created_at")
    return [l.split("|") for l in out.splitlines() if l] if out else []


def task_row(dep, task_id):
    rows = [r for r in task_rows(dep) if r[0] == task_id]
    return rows[0] if rows else None


def audit_events(iid, event_type=None):
    where = f"AND event_type='{event_type}'" if event_type else ""
    out = psql(AUDIT_DB,
               "SELECT seq||'|'||event_type||'|'||coalesce(payload_json::text,'') "
               f"FROM audit_event WHERE instance_id='{iid}' {where} "
               "ORDER BY seq")
    return out.splitlines() if out else []


def start_instance(run, sutra, channel, body, dep):
    """POST the start channel; return (status, response)."""
    status, resp = sutra.post(channel, body)
    run.checks.record(f"sutra.post_{channel}", 200 <= status < 300,
                      f"HTTP {status}")
    return status, resp


def wait_for_task(run, dep, instance_id=None, timeout=20):
    """Poll human_task until a row appears; return its task_id."""
    def found():
        rows = task_rows(dep)
        if instance_id:
            rows = [r for r in rows if r[5] == instance_id]
        open_rows = [r for r in rows if r[1] in ("OPEN", "ASSIGNED")]
        return open_rows[-1][0] if open_rows else None
    return poll(found, timeout)


def wait_for_terminal(run, sutra, iid, timeout=25):
    ok = poll(lambda: sutra.terminal(iid), timeout)
    run.checks.record("sutra.terminal", bool(ok), "instance_state.terminal_at")
    return bool(ok)

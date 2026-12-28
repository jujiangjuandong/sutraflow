"""Shared dual-engine probe library for the SF02 semantic probe suite.

FlowableClient  — Flowable 8.0.0 REST (flowable-rest:8.0.0 on :18081, H2).
SutraClient     — SutraFlow engine HTTP (:18080) + PostgreSQL 16 assertions.
Checks          — per-assertion recorder; any FAIL => non-zero exit.
Evidence        — writes evidence/<run>.json + .log (sanitized: ids only).
"""
import base64
import json
import subprocess
import time
import urllib.error
import urllib.request
import uuid
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]          # tests/flowable8-parity
EVIDENCE = ROOT / "evidence"
FB = "http://127.0.0.1:18081/flowable-rest/service"
SB = "http://127.0.0.1:18080"
FB_AUTH = ("rest-admin", "test")
SUTRA_KEY = "parity-probe-key"
PG_CONTAINER = "sutraflow-postgres"
ENGINE_DB = "sutra"
AUDIT_DB = "sutra_audit"
PACKAGES_HOST_DIR = ROOT.parents[1] / "deploy" / "sutraflow-dev" / "packages"
_SUTRA_CLI_RELEASE = ROOT.parents[1] / "rust" / "target" / "release" / "sutra"
_SUTRA_CLI_DEBUG = ROOT.parents[1] / "rust" / "target" / "debug" / "sutra"
SUTRA_CLI = _SUTRA_CLI_RELEASE if _SUTRA_CLI_RELEASE.exists() else _SUTRA_CLI_DEBUG


class InfraFailure(Exception):
    pass


def http(method, url, *, auth=None, headers=None, data=None, timeout=60):
    """Return (status, parsed). Transport errors raise InfraFailure."""
    req = urllib.request.Request(url, method=method)
    if auth:
        req.add_header("Authorization", "Basic " + base64.b64encode(
            f"{auth[0]}:{auth[1]}".encode()).decode())
    for k, v in (headers or {}).items():
        req.add_header(k, v)
    payload = None
    if data is not None:
        payload = json.dumps(data).encode()
        req.add_header("Content-Type", "application/json")
    try:
        with urllib.request.urlopen(req, data=payload, timeout=timeout) as resp:
            status, raw = resp.status, resp.read()
    except urllib.error.HTTPError as e:
        status, raw = e.code, e.read()
    except Exception as e:
        raise InfraFailure(f"HTTP {method} {url}: {e}")
    body = raw.decode("utf-8", "replace")
    try:
        return status, json.loads(body) if body else None
    except json.JSONDecodeError:
        return status, body


def psql(db, sql):
    proc = subprocess.run(
        ["docker", "exec", PG_CONTAINER, "psql", "-U", "sutraflow", "-d", db,
         "-Atc", sql],
        capture_output=True, text=True, timeout=60)
    if proc.returncode != 0:
        raise InfraFailure(f"psql {db}: {proc.stderr.strip()}")
    return proc.stdout.strip()


def poll(predicate, timeout_s, interval_s=0.4):
    deadline = time.monotonic() + timeout_s
    while True:
        v = predicate()
        if v:
            return v
        if time.monotonic() >= deadline:
            return None
        time.sleep(interval_s)


class Checks:
    def __init__(self, log):
        self.log = log
        self.rows = []

    def record(self, name, ok, detail=""):
        self.rows.append({"name": name, "status": "PASS" if ok else "FAIL",
                          "detail": detail})
        self.log(f"{'PASS' if ok else 'FAIL'} {name}: {detail}")

    @property
    def failed(self):
        return [r for r in self.rows if r["status"] == "FAIL"]


class Flowable:
    """Flowable 8.0.0 REST client. One deployment per scenario."""

    def __init__(self, checks):
        self.c = checks
        self.dep_id = None

    def deploy(self, fixture: Path):
        # multipart via curl (stdlib lacks it)
        proc = subprocess.run(
            ["curl", "-sS", "-o", "-", "-w", "\n%{http_code}", "-X", "POST",
             f"{FB}/repository/deployments", "-u", f"{FB_AUTH[0]}:{FB_AUTH[1]}",
             "-F", f"file=@{fixture}"],
            capture_output=True, text=True, timeout=60)
        if proc.returncode != 0:
            raise InfraFailure(f"flowable deploy curl: {proc.stderr.strip()}")
        out = proc.stdout
        body, _, code = out.rpartition("\n")
        status = int(code.strip())
        dep = json.loads(body) if body else {}
        self.c.record("flowable.deploy_http", status in (200, 201), f"HTTP {status}")
        self.dep_id = dep.get("id")
        return dep

    @staticmethod
    def _rest_vars(variables):
        """Flowable REST takes `variables` as a RestVariable[] array."""
        out = []
        for name, value in (variables or {}).items():
            if isinstance(value, bool):
                t = "boolean"
            elif isinstance(value, int):
                t = "integer"
            elif isinstance(value, float):
                t = "double"
            elif isinstance(value, (list, dict)):
                # JSON-typed variable: Flowable's REST API wants the raw JSON
                # value, not a serialized string (a string reads as a String,
                # not a Collection, and MI fan-out then sees zero iterations).
                t = "json"
            else:
                t = "string"
            out.append({"name": name, "value": value, "type": t})
        return out

    def start(self, key, variables):
        status, inst = http("POST", f"{FB}/runtime/process-instances",
                            auth=FB_AUTH,
                            data={"processDefinitionKey": key,
                                  "variables": self._rest_vars(variables)})
        self.c.record("flowable.start_http", status in (200, 201), f"HTTP {status}")
        return inst.get("id") if isinstance(inst, dict) else None

    def tasks(self, iid):
        status, t = http("GET", f"{FB}/runtime/tasks?processInstanceId={iid}",
                         auth=FB_AUTH)
        return t.get("data", []) if isinstance(t, dict) else []

    def task_keys(self, iid):
        return sorted(t.get("taskDefinitionKey") for t in self.tasks(iid))

    def complete(self, tid, variables=None):
        body = {"action": "complete"}
        if variables:
            body["variables"] = self._rest_vars(variables)
        status, _ = http("POST", f"{FB}/runtime/tasks/{tid}", auth=FB_AUTH,
                         data=body)
        return status

    def complete_all(self, iid, variables=None):
        for t in self.tasks(iid):
            self.complete(t["id"], variables)

    def runtime_gone(self, iid, timeout_s=15):
        def gone():
            code, _ = http("GET", f"{FB}/runtime/process-instances/{iid}",
                           auth=FB_AUTH)
            return code == 404
        ok = poll(gone, timeout_s)
        return bool(ok)

    def historic_process(self, iid):
        def ready():
            code, h = http("GET",
                           f"{FB}/history/historic-process-instances/{iid}",
                           auth=FB_AUTH)
            if isinstance(h, dict) and h.get("endTime"):
                return h
            return None
        return poll(ready, 15)

    def historic_activities(self, iid):
        code, a = http("GET",
                       f"{FB}/history/historic-activity-instances"
                       f"?processInstanceId={iid}&size=500", auth=FB_AUTH)
        return a.get("data", []) if isinstance(a, dict) else []

    def activity_ids(self, iid):
        # All historic activity types — end events matter for branch assertions.
        return [a.get("activityId") for a in self.historic_activities(iid)
                if a.get("activityId")]

    def cleanup(self):
        if self.dep_id:
            code, _ = http("DELETE",
                           f"{FB}/repository/deployments/{self.dep_id}?cascade=true",
                           auth=FB_AUTH)
            self.c.log(f"flowable deployment {self.dep_id} cleanup -> HTTP {code}")


class Sutra:
    """SutraFlow engine client + PostgreSQL 16 state assertions."""

    def __init__(self, checks):
        self.c = checks
        self.deployment_id = None

    # ---- package lifecycle ----
    def deploy_package(self, pkg_src: Path, wait_s=30):
        """Seal pkg_src with `sutra package`, drop into the watched packages
        dir, wait until the deployment reports Active."""
        out = subprocess.run(
            [str(SUTRA_CLI), "package", str(pkg_src), "-o", "/tmp/sf02-parpkgs"],
            capture_output=True, text=True, timeout=120)
        if out.returncode != 0:
            raise InfraFailure(f"sutra package failed: {out.stderr[-800:]}")
        archives = list(Path("/tmp/sf02-parpkgs").glob("*.sutra"))
        Path("/tmp/sf02-parpkgs").mkdir(exist_ok=True)
        archives = [a for a in Path("/tmp/sf02-parpkgs").glob("*.sutra")
                    if a.stat().st_mtime > time.time() - 120]
        if not archives:
            raise InfraFailure("sutra package produced no archive")
        # pick the archive whose name matches the package dir
        want = pkg_src.name
        arch = next((a for a in archives if a.stem == want), archives[-1])
        dest = PACKAGES_HOST_DIR / arch.name
        dest.write_bytes(arch.read_bytes())

        def active():
            code, d = http("GET", f"{SB}/sutra/deployments")
            if not isinstance(d, dict):
                return None
            for a in d.get("active", []):
                if a.get("slot") == arch.name:
                    return a.get("deploymentId")
            for f in d.get("failed", []):
                if f.get("slot") == arch.name:
                    return f"FAILED:{f.get('error')}"
            return None
        dep = poll(active, wait_s)
        if not dep:
            raise InfraFailure(f"deployment {arch.name} never became Active")
        if dep.startswith("FAILED:"):
            raise InfraFailure(f"deployment rejected: {dep}")
        self.deployment_id = dep
        self.c.record("sutra.deploy_active", True,
                      f"{arch.name} -> {dep}")
        return dep

    # ---- messaging ----
    def post(self, channel, body):
        status, resp = http("POST", f"{SB}/channels/{channel}",
                            headers={"Content-Type": "application/json",
                                     "X-Api-Key": SUTRA_KEY},
                            data=body)
        return status, resp

    # ---- state assertions (PostgreSQL 16, superuser read) ----
    def instance_by_alias(self, alias_value):
        # Match retired aliases too: fast-completing instances retire the alias
        # before the first poll, but the mapping is still the instance identity.
        return psql(ENGINE_DB,
                    "SELECT instance_id FROM alias_index "
                    f"WHERE alias_value='{alias_value}'") or None

    def wait_rows(self, iid):
        out = psql(ENGINE_DB,
                   "SELECT node_id||'|'||status||'|'||kind FROM waiting_event "
                   f"WHERE instance_id='{iid}' ORDER BY node_id")
        return [l for l in out.splitlines() if l] if out else []

    def wait_node_ids(self, iid):
        # Message waits only — TIMER boundary rows are waits of a different kind
        # and are asserted separately.
        return sorted(r.split("|")[0] for r in self.wait_rows(iid)
                      if r.split("|")[1] == "WAITING"
                      and r.split("|")[2] == "MESSAGE")

    def terminal(self, iid):
        return psql(ENGINE_DB,
                    "SELECT terminal_at IS NOT NULL FROM instance_state "
                    f"WHERE instance_id='{iid}'") == "t"

    def instance_row_gone(self, iid):
        # Completed instances may be deleted outright (retention); absence of
        # the row after the alias resolved means the instance is gone for good.
        return psql(ENGINE_DB,
                    "SELECT count(*) FROM instance_state "
                    f"WHERE instance_id='{iid}'") == "0"

    # ---- audit-side identity (survives instance/alias deletion) ----
    def audit_marker(self):
        return psql(AUDIT_DB,
                    "SELECT coalesce(max(at)::text,'') FROM audit_event")

    def instance_started_since(self, dep_id, marker):
        return psql(AUDIT_DB,
                    "SELECT instance_id FROM audit_event WHERE deployment_id="
                    f"'{dep_id}' AND event_type='INSTANCE_STARTED' "
                    f"AND at > '{marker}' ORDER BY at DESC LIMIT 1") or None

    def audit_event_exists(self, iid, event_type):
        return psql(AUDIT_DB,
                    "SELECT count(*) FROM audit_event WHERE instance_id="
                    f"'{iid}' AND event_type='{event_type}'") != "0"

    def failed(self, iid):
        return psql(AUDIT_DB,
                    "SELECT count(*) FROM audit_event WHERE instance_id="
                    f"'{iid}' AND event_type='INSTANCE_FAILED'") != "0"

    def alias_live(self, alias_value):
        return psql(ENGINE_DB,
                    "SELECT live FROM alias_index "
                    f"WHERE alias_value='{alias_value}'") == "t"

    def audit_seq(self, iid):
        out = psql(AUDIT_DB,
                   "SELECT event_type||'|'||coalesce(node_id,'') "
                   f"FROM audit_event WHERE instance_id='{iid}' ORDER BY seq")
        seq = []
        for line in out.splitlines():
            et, _, node = line.partition("|")
            seq.append(et + (f":{node}" if node else ""))
        return seq

    def node_enter_count(self, iid, node_id):
        return int(psql(AUDIT_DB,
                        "SELECT count(*) FROM audit_event WHERE instance_id="
                        f"'{iid}' AND event_type='NODE_ENTERED' "
                        f"AND node_id='{node_id}'") or "0")


def unique_e2e(tag):
    return f"{tag}-{datetime.now(timezone.utc).strftime('%Y%m%d%H%M%S')}-" \
           f"{uuid.uuid4().hex[:8]}"


class Run:
    """One probe scenario execution: log + checks + evidence files."""

    def __init__(self, scenario_id, title):
        self.scenario_id = scenario_id
        self.title = title
        self.run_id = f"{scenario_id.lower()}-{datetime.now(timezone.utc).strftime('%Y%m%d-%H%M%S')}-{uuid.uuid4().hex[:8]}"
        EVIDENCE.mkdir(exist_ok=True)
        self.json_path = EVIDENCE / f"{self.run_id}.json"
        self.log_path = EVIDENCE / f"{self.run_id}.log"
        self._log_file = self.log_path.open("w")
        self.checks = Checks(self.log)
        self.observations = {"scenario": scenario_id, "title": title,
                             "run_id": self.run_id}

    def log(self, msg):
        line = f"[{datetime.now(timezone.utc).isoformat(timespec='seconds')}] {msg}"
        print(line, flush=True)
        self._log_file.write(line + "\n")
        self._log_file.flush()

    def finish(self):
        self.observations["checks"] = self.checks.rows
        failed = self.checks.failed
        self.observations["result"] = "PASS" if not failed else "FAIL"
        self.observations["failed_checks"] = [f["name"] for f in failed]
        self.json_path.write_text(json.dumps(self.observations, indent=2) + "\n")
        self.log(f"wrote {self.json_path}")
        self.log(f"wrote {self.log_path}")
        self.log(f"{self.scenario_id} result: {self.observations['result']} "
                 f"({len(self.checks.rows) - len(failed)}/{len(self.checks.rows)} checks)")
        self._log_file.close()
        return 0 if not failed else 1

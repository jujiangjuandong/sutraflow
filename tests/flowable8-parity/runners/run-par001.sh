#!/bin/bash
# PAR-001 dual-engine driver. Requires:
#   - flowable/flowable-rest:8.0.0 on :18081 (rest-admin:test)
#   - sutra-engine on :18080 with approval-hold deployed
#   - deploy/sutraflow-dev postgres on :15432 (for state assertions)
# Emits normalized observations to evidence/par001-*.json.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=evidence
FB=http://127.0.0.1:18081/flowable-rest/service
SB=http://127.0.0.1:18080
AUTH="rest-admin:test"
E2E="PAR001-$(date +%s)"

# --- Flowable side ---
DEP=$(curl -s -u "$AUTH" -F "file=@fixtures/par001-approval.bpmn20.xml" "$FB/repository/deployments")
IID=$(curl -s -u "$AUTH" -X POST "$FB/runtime/process-instances" \
  -H 'Content-Type: application/json' \
  -d '{"processDefinitionKey":"par001-approval","businessKey":"'$E2E'"}' \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])')
TASKS_BEFORE=$(curl -s -u "$AUTH" "$FB/runtime/tasks?processInstanceId=$IID" \
  | python3 -c 'import json,sys; d=json.load(sys.stdin)["data"]; print(json.dumps([{"taskDefinitionKey":t["taskDefinitionKey"],"name":t["name"]} for t in d]))')
TID=$(curl -s -u "$AUTH" "$FB/runtime/tasks?processInstanceId=$IID" \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["data"][0]["id"])')
curl -s -o /dev/null -u "$AUTH" -X POST "$FB/runtime/tasks/$TID" \
  -H 'Content-Type: application/json' -d '{"action":"complete"}'
sleep 1
FLOWABLE=$(python3 - "$IID" <<'PY'
import json,sys,urllib.request,base64
iid=sys.argv[1]
def get(p):
    r=urllib.request.Request("http://127.0.0.1:18081/flowable-rest/service"+p)
    r.add_header("Authorization","Basic "+base64.b64encode(b"rest-admin:test").decode())
    try: return json.load(urllib.request.urlopen(r))
    except Exception as e:
        return {"http_error":str(e)}
rt=get(f"/runtime/process-instances/{iid}")
hist=get(f"/history/historic-process-instances/{iid}")
print(json.dumps({"runtime_instance":rt,"historic_state":hist.get("state"),
  "end_activity":hist.get("endActivityId"),"ended":bool(hist.get("endTime"))},indent=1))
PY
)

# --- SutraFlow side ---
curl -sS -X POST "$SB/channels/approval-request" \
  -H 'Content-Type: application/json' -H 'X-Api-Key: approval-demo-key' \
  -d '{"ApprovalRequest":{"E2EId":"'$E2E'-S","Amount":"1.00"}}' -o /dev/null
sleep 1
SUTRA_WAIT=$(docker exec sutraflow-postgres psql -U sutraflow -d sutra -Atc \
  "SELECT count(*) FROM waiting_event w JOIN alias_index a ON a.instance_id=w.instance_id WHERE a.alias_value='${E2E}-S' AND a.live;")
curl -sS -X POST "$SB/channels/approval-decision" \
  -H 'Content-Type: application/json' -H 'X-Api-Key: approval-demo-key' \
  -d '{"ApprovalDecision":{"E2EId":"'$E2E'-S","Decision":"APPROVE"}}' -o /dev/null
sleep 1
SUTRA_END=$(docker exec sutraflow-postgres psql -U sutraflow -d sutra -Atc \
  "SELECT (SELECT count(*) FROM instance_state i JOIN alias_index a ON a.instance_id=i.instance_id WHERE a.alias_value='${E2E}-S' AND i.terminal_at IS NOT NULL) || '/' || (SELECT live::text FROM alias_index WHERE alias_value='${E2E}-S');")

cat > "$OUT/par001-$(date +%Y%m%d-%H%M%S).json" <<JSON
{
  "scenario": "PAR-001",
  "e2e": "$E2E",
  "flowable8": {"tasks_at_wait": $TASKS_BEFORE, "after_complete": $FLOWABLE},
  "sutraflow": {"wait_rows": $SUTRA_WAIT, "terminal_and_alias": "$SUTRA_END"}
}
JSON
echo "wrote $OUT/par001-*.json — compare with evidence/par001-result.md rubric"

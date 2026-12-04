# Flowable 8 Parity Harness

Dual-engine behavioral comparison: the same numbered scenario drives a real
Flowable 8.0.0 engine and a real SutraFlow engine, then compares observable
business semantics (instance state, wait point, variables, terminal status,
history). IDs/timestamps are normalized; functional differences are never
normalized away.

## Layout

- `fixtures/` — shared BPMN 2.0 XML usable by both engines.
- `scenarios/` — numbered scenario definitions (`PAR-NNN`); reserved for
  per-scenario spec files (PAR-001 is specified in this README).
- `runners/` — scenario drivers. Currently `run-par001.sh` (self-contained;
  emits normalized JSON observations + per-assertion results).
- `evidence/` — captured run outputs (`par001-*.json`, `par001-*.log`) and
  diff reports (`par001-result.md`).

## Persistence note (read before comparing)

- Flowable side: `flowable/flowable-rest:8.0.0` container `flowable-parity`,
  REST API on `127.0.0.1:18081`, auth `rest-admin:test`. Its embedded store
  is **H2** — not PostgreSQL.
- SutraFlow side: `sutra-engine` on `127.0.0.1:18080` with the
  `deploy/sutraflow-dev` stack — real **PostgreSQL 16** on
  `127.0.0.1:15432` (engine DB `sutra` + independent audit DB `sutra_audit`).

PAR-001 therefore compares *engine behavior*, not storage engines: a
Flowable-on-PostgreSQL run has **not** been performed and is not claimed.

## Scenario PAR-001 — simple approval wait → complete

BPMN: start → userTask (`approve` in the fixture / `UserTask_AwaitDecision`
in the SutraFlow approval-hold package) → end. Both engines must show:

1. deploy OK, start instance OK.
2. instance active, waiting at the userTask node (asserted by node id, not
   just "a wait exists").
3. complete the wait → instance ends (terminal), no residual wait, history
   records the full path.

Normalization: instance/task IDs and timestamps stripped; node ids kept.

## Running

```bash
# Flowable reference (docker) — container name and host port must match the
# runner's defaults (:18081):
docker run -d --name flowable-parity -p 18081:8080 flowable/flowable-rest:8.0.0

# SutraFlow + PostgreSQL 16: see deploy/sutraflow-dev/README.md
# (engine on :18080, packages dropped into deploy/sutraflow-dev/packages/).

./runners/run-par001.sh   # emits evidence/par001-<run-id>.{json,log}
```

`run-par001.sh` exits 0 only when every assertion passes (20 checks in the
current revision); exit 1 = assertion failure, 2 = infrastructure failure.
Each run uses a unique business key / E2E id, so it is safe to re-run; the
Flowable deployment is cascade-deleted afterwards.

Scenario results are recorded in `evidence/`; a scenario only counts as
PASS when both engines reach the same normalized terminal observation, or the
difference is recorded as an accepted divergence with an ADR.

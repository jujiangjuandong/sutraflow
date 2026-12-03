# Flowable 8 Parity Harness

Dual-engine behavioral comparison: the same numbered scenario drives a real
Flowable 8.0.0 engine and a real SutraFlow engine, then compares observable
business semantics (instance state, wait point, variables, terminal status,
history). IDs/timestamps are normalized; functional differences are never
normalized away.

## Layout

- `fixtures/` — shared BPMN 2.0 XML usable by both engines.
- `scenarios/` — numbered scenario definitions (`PAR-NNN`).
- `runners/` — per-engine drivers (`flowable8.sh`, `sutraflow.sh`) emitting
  normalized JSON observations.
- `evidence/` — captured run outputs and diff reports.

## Scenario PAR-001 — simple approval wait → complete

BPMN: start → userTask (`approve`) → end. Both engines must show:

1. deploy OK, start instance OK.
2. instance active, waiting at `approve`.
3. complete the wait → instance ends (terminal), no residual wait.

Flowable side: `flowable/flowable-rest:8.0.0` container (H2), REST API.
SutraFlow side: `sutra-engine` + sealed package, channel resume.
Normalization: instance/task IDs and timestamps stripped; node ids kept.

## Running

```bash
# Flowable reference (docker):
docker run -d --name flowable-parity -p 8080:8080 flowable/flowable-rest:8.0.0

# SutraFlow: see deploy/sutraflow-dev/README.md, engine on :18080.

./runners/run-par001.sh   # emits evidence/par001-*.json + diff summary
```

Scenario results are recorded in `evidence/`; a scenario only counts as
PASS when both engines reach the same normalized terminal observation, or the
difference is recorded as an accepted divergence with an ADR.

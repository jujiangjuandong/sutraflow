# SF01 audit evidence index

Source-level audit performed against the locked tree (no engine-code changes).
Key files inspected:

- `rust/crates/sutra-bpmn/src/model.rs` — full `Node` enum (all BPMN node kinds)
- `rust/crates/sutra-bpmn/src/loader.rs` — BPMN + `q:` extension loading,
  multiInstanceLoopCharacteristics (~L1682), validation rejections
- `rust/crates/sutra-persistence/src/stores/` — 19 stores; **no task store**
- `rust/crates/sutra-engine/src/server.rs` — route table L925–1790
  (health/deployments/instances/channels/external-tasks/admin/migrate)
- `rust/crates/sutra-engine/src/admin.rs` — admin auth gating (closed by
  default; observed 503-path log at startup)
- `rust/crates/sutra-executor/src/` — token executor, variables, datastore
- Live DB inspection: 21 engine tables + RLS policies (`alias_index`,
  `instance_state`, `waiting_event`, `outbox_entry`, `inbox_seen`,
  `timer_schedule`, `lease`, `dead_letter`, `external_task`, `data_key`, …)

## Live executions backing status claims

| Claim | Evidence |
|---|---|
| Deploy + register | engine log `archive verified and prepared (REGISTERED)`; `/sutra/health/ready` deployments=1 |
| Park / wait / resume / terminal | `evidence/sf00/postgres-lifecycle.md`; PAR-001 run |
| Restart recovery | SIGTERM → restart → decision correlated, alias retired, terminal_at set |
| Audit independence | 9 `audit_event` rows in `sutra_audit` DB; spool dir configured |
| Alias conflict / uncorrelated relay | 409 `SUTRA.INBOUND.ALIAS_CONFLICT_REJECT`, 500 `SUTRA.RUNTIME.RELAY.CORRELATION_NOT_FOUND` (RFC-7807) |
| RLS enforcement | startup refusal on BYPASSRLS role; per-deployment RLS policies in `\d` output |
| Flowable 8 reference runs | `tests/flowable8-parity/evidence/par001-flowable8.log`, `par001-result.md`, machine run `par001-20261204-000426-ce6d0d20.{json,log}` (20/20 PASS; Flowable=H2, SutraFlow=PG16) |

## NOT RUN / unverified items (explicit)

- XXE/entity-expansion probes against BPMN/DMN/XSD parsers.
- FEEL/DMN TCK-level matrices; hit-policy edge cases.
- Migration semantic matrix (historic-node rollback, 1:N/N:1, MI-state).
- Multi-instance voting/dynamic sign scenarios.
- Signal/conditional event execution (no node kinds in model).
- SSRF/DNS-pinning on outbound HTTP (no public callback available).
- Browser/UI paths — N/A (no UI in scope this round).
- ARM64/Linux-x86 parity runs — Linux x86_64 covered by upstream CI + new
  sutraflow-dev.yml; ARM64 macOS build NOT RUN.

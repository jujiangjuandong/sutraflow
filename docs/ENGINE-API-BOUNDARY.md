# Engine API Boundary — SutraFlow

Normative surface for integrators (PigX-Rust, Didaima, third parties).
Business-semantics compatibility with Flowable is the goal; wire-path
compatibility is NOT required this round.

## Public HTTP surface (sutra-engine, observed in `server.rs` routes)

| Surface | Routes | Auth |
|---|---|---|
| Health | `GET /sutra/health/live`, `/sutra/health/ready` | none |
| Deployments | `GET /sutra/deployments`, `/{id}`, `/{id}/openapi` | channel auth where configured |
| Instances | `GET /sutra/instances`, `/{id}`, `POST /{id}/cancel` | same |
| Channels | `POST /channels/{name}` — typed intake per deployment | per-channel apikey/mTLS/JWT |
| External tasks | `POST /sutra/external-tasks/fetch-and-lock`, `/{id}/complete`, `/{id}/failure` | worker auth |
| Admin | `/admin/deployments*`, `/admin/instances*`, `/admin/instances/{id}/history`, `/admin/instances/{id}/migrate`, `/admin/instances/migrate`, `/admin/dead-letters*`, `/admin/subjects/erase` | closed until auth-key/OIDC configured |

## Planned additions (SF03/SF09 — do not exist yet)

- `TaskService` analogue: `/sutra/tasks` query/claim/complete/reject/
  delegate/transfer + history — semantics per FLOWABLE8-PARITY-MATRIX §C.
- `JobService` analogue: timer/job query, suspend/resume, dead-letter ops.
- `HistoryService` analogue: typed history queries (audit DB backed).
- `IdentityProvider SPI`: users/groups/tenants resolution — required before
  candidate-group semantics can be real (principle §2.1: no PigX UPMS coupling).
- Rust SDK: formal `sutra-sdk` crate wrapping the engine library + REST client.

## Stability rules

- Errors are RFC-7807 problem+json with stable `code` fields
  (`SUTRA.*`) — integrators may rely on codes, not prose.
- Deployment identity = content hash; archives are immutable inputs.
- Engine state is authoritative; adapters observe via API/audit only.
- `sutra-*` crate/config/protocol names are frozen compatibility surface
  until an explicit ADR changes them.

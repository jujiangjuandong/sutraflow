# SutraFlow dev stack (SF00-03)

Isolated PostgreSQL 16 + SutraFlow engine environment for local verification.
Project name, ports, databases and volumes are independent — it does not touch
other projects' containers or data.

## Services

| Service    | Image / build                          | Port (host)              |
|------------|----------------------------------------|--------------------------|
| postgres   | `postgres:16-alpine`                   | `127.0.0.1:15432`        |
| engine     | `rust/Dockerfile` → `sutraflow-engine:dev` | `127.0.0.1:18080`     |

Databases on the single PostgreSQL 16 instance (separate databases = separate
blast radius; production should use separate instances — the engine warns
`SUTRA.CONFIG.AUDIT.SAME_SERVER`):

- `sutra` — engine state (instances, outbox, inbox, timers, leases, RLS).
- `sutra_audit` — independent audit store.

Roles:

- `sutraflow` — POSTGRES_USER, superuser, migration/admin role.
- `sutraflow_app` — engine runtime role: `LOGIN NOBYPASSRLS`, non-superuser.
  The engine refuses to serve on a BYPASSRLS role
  (`SUTRA.STARTUP.RLS_BYPASS_RISK`).

## Usage

```bash
# 1. start postgres
docker compose -f deploy/sutraflow-dev/docker-compose.yml up -d postgres

# 2. apply schema migrations (engine + audit)
rust/target/release/sutra migrate \
  --url postgres://sutraflow:$SUTRA_DB_PASSWORD@127.0.0.1:15432/sutra \
  --audit-url postgres://sutraflow:$SUTRA_DB_PASSWORD@127.0.0.1:15432/sutra_audit

# 3. seal a deployment package into ./packages
docker compose -f deploy/sutraflow-dev/docker-compose.yml up -d --build engine

# health (the image is distroless — poll from the host):
curl -fsS http://127.0.0.1:18080/sutra/health/live
curl -fsS http://127.0.0.1:18080/sutra/health/ready
```

Drop sealed `.sutra` archives into `./packages/` — the engine watches the
directory and hot-deploys them (adding = deploy, removing = undeploy).

Teardown:

```bash
docker compose -f deploy/sutraflow-dev/docker-compose.yml down      # keep data
docker compose -f deploy/sutraflow-dev/docker-compose.yml down -v   # wipe volumes
```

## Configuration

All credentials default to dev-only values and are overridable via env vars
(`SUTRA_DB_USER`, `SUTRA_DB_PASSWORD`, `SUTRA_PG_PORT`, `SUTRA_HTTP_PORT_HOST`,
`RUST_LOG`). No production secrets belong here.

# Security Boundary — SutraFlow

What the engine trusts, what it must never trust, and the controls that exist
today (v0.9.0 baseline) vs. what SF08 must add.

## Trust boundaries

1. **Untrusted input**: channel messages (HTTP/broker), BPMN/DMN XML,
   expressions (FEEL), deployment archives, admin API calls.
2. **Trusted core**: `sutra-engine` + `sutra-executor`; the only writer of
   `instance_state`. Nothing above it may mutate engine state directly
   (task §2.3 — engine authority).
3. **Data plane**: PostgreSQL (engine + audit), object store, secret
   resolvers, outbound HTTP/broker destinations.

## Controls present in v0.9.0 (verified in source/logs)

- **RLS per deployment_id** on engine tables; engine refuses BYPASSRLS/superuser
  datasource roles at startup (`SUTRA.STARTUP.RLS_BYPASS_RISK` — observed live).
- **Secrets by reference only**: `env:`/`secret:`/`${…}`/vendor schemes;
  literal secrets rejected at package validation (CLAUDE.md rule 6).
- **Envelope encryption** for sensitive vars: `data_key` store,
  `sutra crypto` KEK-wrap provisioning, per-tenant DEK, blind index.
- **Admin surface closed by default**: `/admin/*` → 503 until auth-key or
  OIDC configured (observed in startup log).
- **Audit**: independent audit DB + durable on-disk spool; append-only;
  GDPR `/admin/subjects/erase`; audit events carry deployment/instance
  correlation.
- **Inbox dedup** (`inbox_seen`) and **alias conflict rejection**
  (409 `SUTRA.INBOUND.ALIAS_CONFLICT_REJECT` — observed live).
- **Dead-letter** store + replay API; no silent drops.
- **Outbound transports** are SPI-registered; concrete egress is explicit
  per deployment package.

## Controls to verify / add (SF08, honest NOT RUN list)

- XXE / entity-expansion in BPMN, DMN, schema XSD parsing — dedicated tests.
- FEEL expression resource limits (depth/size/time) — audit `sutra-feel`.
- SSRF + DNS-rebinding on HTTP channel calls and any future outbound client —
  port the *requirement* proven in PigX P16-R (bound address, no redirect,
  timeout, private-range deny) to Rust transports; Java code is reference only.
- Request body size limits, path traversal in `.sutra` archives and
  `scripts/`/`schemas/` package paths.
- Tenant model: today tenant ≈ deployment package label + RLS; cross-tenant
  identity/claims need the Identity Provider SPI (with SF03).
- TLS everywhere: postgres/brokers/HTTP — rustls with platform verifier;
  verify cert pinning options for internal mTLS.
- Log redaction: `sutra-redactor-*` SPI exists; verify no payload/secret
  leakage in default JSON logs (observed logs contain no secrets — good).

## Explicit prohibitions (task §2.3/§2.4)

- No business-service writes to engine tables.
- No in-memory-only queues for business-critical events.
- No HTTP-200 masking of execution failure (error paths return RFC-7807
  diagnostics — observed: 409/500 problem+json bodies).

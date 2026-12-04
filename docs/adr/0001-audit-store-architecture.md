# ADR-0001: Keep upstream audit-store architecture (independent audit DB + durable spool)

Status: accepted (baseline confirmation, no change proposed)

## Context

Task §2.4 requires PostgreSQL 16 as primary DB and mandates preserving the
upstream v0.9.0 audit design (separate audit database + persistent spool)
unless evidence + ADR justify change.

## Decision

Retain upstream design unchanged:

- Engine state DB and audit DB are separate databases (dev stack runs them on
  one PG16 instance with a `SUTRA.CONFIG.AUDIT.SAME_SERVER` warning; production
  guidance = separate instances).
- Durable on-disk audit spool (`SUTRA_AUDIT_SPOOL_DIR`) buffers audit events
  across audit-DB outages; a shipper drains it.
- Audit schema family V200–V299 applies to the audit DB via
  `sutra migrate --audit-url`.

## Consequences

- Audit survives engine-DB loss and audit-DB outages (verified mechanism in
  source; live verification of spool failover is a SF08 scenario).
- Dev compose provisions both DBs + spool volume (`deploy/sutraflow-dev/`).
- Any future consolidation must come back here with evidence.

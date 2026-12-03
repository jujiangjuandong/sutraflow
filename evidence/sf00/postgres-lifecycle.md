# SF00-03 real PostgreSQL verification

- migrate: engine head V1401, audit head V206
- park: POST /channels/approval-request E2EId=E2E-SF00-1 -> instance 4986e9b6-06c2-45e8-8429-abb133a2f44b
- alias conflict on duplicate -> 409 SUTRA.INBOUND.ALIAS_CONFLICT_REJECT
- engine SIGTERM; instance_state/waiting_event/alias_index persisted
- restart: health UP, deployment dep-76103bce09bc47fd86032a1b re-REGISTERED
- resume: POST /channels/approval-decision APPROVE -> alias retired (live=f), terminal_at set
- audit_event rows: 9 in independent sutra_audit DB; outbox/inbox drained

-- Per-instance journal sequence for TASK_* audit events (SF03-E).
--
-- Executor audit events number an instance's journal from 1 upward and the
-- (deployment_id, instance_id, seq) UNIQUE constraint on audit_event is the
-- cross-replica dedup guard — task API events MUST NOT collide with them. The
-- task-event counter allocates from TASK_EVENT_SEQ_BASE (1_000_000_000) upward,
-- a band no executor pass can reach, persisted in the ENGINE database inside the
-- same transaction style as every other engine write (deployment-RLS).
CREATE TABLE human_task_event_seq (
  deployment_id VARCHAR(64) NOT NULL,
  instance_id   UUID         NOT NULL,
  next_seq      BIGINT       NOT NULL,
  PRIMARY KEY (deployment_id, instance_id)
);

ALTER TABLE human_task_event_seq ENABLE ROW LEVEL SECURITY;
CREATE POLICY human_task_event_seq_deployment_iso ON human_task_event_seq
  USING (deployment_id = current_setting('sutra.deployment_id', true));

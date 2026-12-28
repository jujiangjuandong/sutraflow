-- SQL Server dialect of the SF04 wait-row addendum
-- (PostgreSQL reference: V806__waiting_event_activity_instance.sql in the Rust tree).
-- activity_instance_id is the <instance_id>:<seq> activation the token parked under;
-- '' is the pre-SF04/unscoped sentinel. The PK grows by it so a multi-instance inner
-- activity can park one WAITING row per concurrent iteration at the same node_id.
-- The record path deletes a still-WAITING '' row for the same
-- (deployment_id, instance_id, node_id) when it writes a real activity id (upgrade
-- reconciliation — same logical wait, not two); RESOLVED '' rows are history.
-- The GO separator splits the batches: the PK swap must compile before nothing else
-- references the new column, and the ALTERs are independent statements.

ALTER TABLE waiting_event ADD
  activity_instance_id NVARCHAR(255) COLLATE Latin1_General_100_BIN2 NOT NULL
    CONSTRAINT df_waiting_event_aii DEFAULT '';
GO
ALTER TABLE waiting_event DROP CONSTRAINT pk_waiting_event;
GO
ALTER TABLE waiting_event
  ADD CONSTRAINT pk_waiting_event PRIMARY KEY NONCLUSTERED
    (deployment_id, instance_id, node_id, activity_instance_id);

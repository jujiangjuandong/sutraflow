-- MySQL/MariaDB dialect of the SF04 wait-row addendum
-- (PostgreSQL reference: V806__waiting_event_activity_instance.sql in the Rust tree).
-- activity_instance_id is the <instance_id>:<seq> activation the token parked under;
-- '' is the pre-SF04/unscoped sentinel. The PK grows by it so a multi-instance inner
-- activity can park one WAITING row per concurrent iteration at the same node_id.
-- The record path deletes a still-WAITING '' row for the same
-- (deployment_id, instance_id, node_id) when it writes a real activity id (upgrade
-- reconciliation — same logical wait, not two); RESOLVED '' rows are history.

ALTER TABLE waiting_event
  ADD COLUMN activity_instance_id VARCHAR(255) NOT NULL DEFAULT '',
  DROP PRIMARY KEY,
  ADD PRIMARY KEY (deployment_id, instance_id, node_id, activity_instance_id);

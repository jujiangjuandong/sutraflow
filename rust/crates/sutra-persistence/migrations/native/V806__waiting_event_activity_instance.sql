-- Schema addendum, Rust engine only: activity-instance-scoped wait rows (SF04,
-- docs/SF04-MULTI-INSTANCE-ADR.md). This migration lives in the Rust tree (never in the
-- reference baseline's migration resources); the shared sutra_schema_history ledger keeps
-- the two runners interoperable, and the version continues the waitstate V8xx namespace.
--
--   activity_instance_id  the <instance_id>:<seq> activation the token parked under.
--                         '' (empty) is the pre-SF04/unscoped sentinel: rows written before
--                         this column existed, and waits whose snapshot carries no
--                         sutra.waitAct binding, land on it.
--
-- Why the primary key grows: a multi-instance inner activity (e.g. a <q:task> userTask
-- with <multiInstanceLoopCharacteristics>) parks ONE wait per concurrent iteration at the
-- SAME node_id. (deployment_id, instance_id, node_id) can no longer identify a wait row —
-- the activity_instance_id is the per-iteration discriminator, exactly as it already is
-- for human_task rows (V1501).
--
-- Upgrade reconciliation: an instance suspended before this migration re-records its whole
-- frontier on its next park step (repark_commit rewrites every waiting node), so the
-- record path deletes a still-WAITING '' row for the same (deployment, instance, node)
-- when it writes a row carrying a real activity id — the legacy row and the new row are
-- the same logical wait, not two. RESOLVED '' rows are history and are never touched.

ALTER TABLE waiting_event
  ADD COLUMN activity_instance_id VARCHAR(255) NOT NULL DEFAULT '';

ALTER TABLE waiting_event DROP CONSTRAINT waiting_event_pkey;
ALTER TABLE waiting_event
  ADD PRIMARY KEY (deployment_id, instance_id, node_id, activity_instance_id);

-- Durable human-task entity (SF03-A, docs/SF03-HUMAN-TASK-ADR.md). One row per managed
-- userTask activation: the AUTHORITATIVE task state, written in the same step commit that
-- parks the instance's token (snapshot + waiting_event + this row, one transaction). The
-- audit database's TASK_* events are the reliable projection; this table is the record.
--
-- Identity: (deployment_id, instance_id, activity_instance_id) is unique — a re-entered
-- node mints a new activity_instance_id (<instance>:<activation_seq>, SF02-02) and therefore
-- a NEW task row; a late request naming the old activity can never complete the new task.
--
-- Deployment-scoped like every engine table: explicit deployment_id binds plus the
-- PostgreSQL RLS policy keyed off the sutra.deployment_id GUC.
CREATE TABLE human_task (
  task_id               UUID PRIMARY KEY,
  deployment_id         VARCHAR(64) NOT NULL,
  tenant_id             VARCHAR(128) NOT NULL,
  instance_id           UUID NOT NULL,
  process_id            VARCHAR(255) NOT NULL,
  process_version       VARCHAR(64) NOT NULL DEFAULT '',
  node_id               VARCHAR(255) NOT NULL,
  activity_instance_id  VARCHAR(128) NOT NULL,
  name                  VARCHAR(512) NOT NULL DEFAULT '',
  status                VARCHAR(16) NOT NULL,
  assignee              VARCHAR(255),
  owner                 VARCHAR(255),
  candidate_users       TEXT[] NOT NULL DEFAULT '{}',
  candidate_groups      TEXT[] NOT NULL DEFAULT '{}',
  priority              INTEGER NOT NULL DEFAULT 50,
  due_date              TIMESTAMP WITH TIME ZONE,
  follow_up_date        TIMESTAMP WITH TIME ZONE,
  local_variables       JSONB NOT NULL DEFAULT '{}',
  version               INTEGER NOT NULL DEFAULT 1,
  created_at            TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT CURRENT_TIMESTAMP,
  claimed_at            TIMESTAMP WITH TIME ZONE,
  assigned_at           TIMESTAMP WITH TIME ZONE,
  completed_at          TIMESTAMP WITH TIME ZONE,
  cancelled_at          TIMESTAMP WITH TIME ZONE,
  cancel_reason         TEXT,
  idempotency_key       VARCHAR(320) NOT NULL
);

-- One task per activity activation: creation is replay-safe (a re-driven park of the same
-- activity cannot double-insert) and re-entry mints a new activity id (a new task).
CREATE UNIQUE INDEX human_task_activity ON human_task
  (deployment_id, instance_id, activity_instance_id);
CREATE UNIQUE INDEX human_task_idem ON human_task (deployment_id, idempotency_key);

-- Inbox/todo/history query paths: tenant + status + priority ordering.
CREATE INDEX human_task_todo ON human_task
  (deployment_id, tenant_id, status, priority DESC, created_at);
-- Instance cascade: cancel every open task of a terminating instance.
CREATE INDEX human_task_instance ON human_task (deployment_id, instance_id);
-- Assignee lookups (my tasks, done tasks).
CREATE INDEX human_task_assignee ON human_task (deployment_id, tenant_id, assignee, status);

ALTER TABLE human_task ENABLE ROW LEVEL SECURITY;
CREATE POLICY human_task_deployment_iso ON human_task
  USING (deployment_id = current_setting('sutra.deployment_id', true));

-- Append-only comment log (SF03-B). seq is per-task monotonic, assigned under the same
-- row lock discipline as the audit journal's ordinal.
CREATE TABLE human_task_comment (
  task_id       UUID NOT NULL REFERENCES human_task (task_id) ON DELETE CASCADE,
  deployment_id VARCHAR(64) NOT NULL,
  seq           INTEGER NOT NULL,
  author        VARCHAR(255) NOT NULL,
  body          TEXT NOT NULL,
  created_at    TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT CURRENT_TIMESTAMP,
  PRIMARY KEY (task_id, seq)
);
ALTER TABLE human_task_comment ENABLE ROW LEVEL SECURITY;
CREATE POLICY human_task_comment_deployment_iso ON human_task_comment
  USING (deployment_id = current_setting('sutra.deployment_id', true));

-- Runtime identity links attached after creation (SF03-B Identity Links).
CREATE TABLE human_task_identity_link (
  task_id       UUID NOT NULL REFERENCES human_task (task_id) ON DELETE CASCADE,
  deployment_id VARCHAR(64) NOT NULL,
  seq           INTEGER NOT NULL,
  kind          VARCHAR(8) NOT NULL,
  value         VARCHAR(255) NOT NULL,
  created_at    TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT CURRENT_TIMESTAMP,
  PRIMARY KEY (task_id, seq),
  CHECK (kind IN ('USER', 'GROUP'))
);
ALTER TABLE human_task_identity_link ENABLE ROW LEVEL SECURITY;
CREATE POLICY human_task_identity_link_deployment_iso ON human_task_identity_link
  USING (deployment_id = current_setting('sutra.deployment_id', true));

-- Durable status-transition log — the queryable record behind the audit spool's TASK_*
-- projection. Written in the same step transaction as the task UPDATE.
CREATE TABLE human_task_history (
  task_id       UUID NOT NULL REFERENCES human_task (task_id) ON DELETE CASCADE,
  deployment_id VARCHAR(64) NOT NULL,
  seq           INTEGER NOT NULL,
  from_status   VARCHAR(16),
  to_status     VARCHAR(16) NOT NULL,
  actor         VARCHAR(255),
  detail_json   JSONB NOT NULL DEFAULT '{}',
  at            TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT CURRENT_TIMESTAMP,
  PRIMARY KEY (task_id, seq)
);
ALTER TABLE human_task_history ENABLE ROW LEVEL SECURITY;
CREATE POLICY human_task_history_deployment_iso ON human_task_history
  USING (deployment_id = current_setting('sutra.deployment_id', true));

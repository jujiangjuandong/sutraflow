-- SutraFlow dev stack bootstrap. Runs once on first `docker compose up`.
--
-- Creates:
--   * the independent audit database `sutra_audit`
--   * `sutraflow_app`, the dedicated engine role. It is LOGIN + NOBYPASSRLS and
--     NOT a superuser: the engine refuses to start on a role that can bypass
--     row-level security (SUTRA.STARTUP.RLS_BYPASS_RISK). `sutraflow` (the
--     POSTGRES_USER superuser) remains the migration/admin role.
--
-- Default privileges are declared FOR ROLE sutraflow so tables/sequences the
-- migration role creates later are automatically usable by sutraflow_app.
-- Run `sutra migrate` (and `sutra migrate --audit-url`) as `sutraflow`.

CREATE DATABASE sutra_audit;

CREATE ROLE sutraflow_app LOGIN NOBYPASSRLS PASSWORD 'sutraflow-dev-only';

GRANT ALL ON DATABASE sutra TO sutraflow_app;
GRANT ALL ON DATABASE sutra_audit TO sutraflow_app;

-- Existing objects (in case init re-runs against a populated volume).
GRANT ALL ON ALL TABLES IN SCHEMA public TO sutraflow_app;
GRANT ALL ON ALL SEQUENCES IN SCHEMA public TO sutraflow_app;

-- Future objects created by the migration role.
ALTER DEFAULT PRIVILEGES FOR ROLE sutraflow IN SCHEMA public
    GRANT ALL ON TABLES TO sutraflow_app;
ALTER DEFAULT PRIVILEGES FOR ROLE sutraflow IN SCHEMA public
    GRANT ALL ON SEQUENCES TO sutraflow_app;

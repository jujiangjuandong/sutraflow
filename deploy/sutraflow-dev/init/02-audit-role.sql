-- Grants for the engine runtime role inside the audit database.
-- 01-audit-db.sql runs against POSTGRES_DB (sutra); this file switches to
-- sutra_audit so default privileges cover tables the audit migrations
-- (V200-V299, applied later by `sutra migrate --audit-url`) will create.
\connect sutra_audit

GRANT ALL ON ALL TABLES IN SCHEMA public TO sutraflow_app;
GRANT ALL ON ALL SEQUENCES IN SCHEMA public TO sutraflow_app;
ALTER DEFAULT PRIVILEGES FOR ROLE sutraflow IN SCHEMA public
    GRANT ALL ON TABLES TO sutraflow_app;
ALTER DEFAULT PRIVILEGES FOR ROLE sutraflow IN SCHEMA public
    GRANT ALL ON SEQUENCES TO sutraflow_app;

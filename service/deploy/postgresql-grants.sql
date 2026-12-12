-- Run as the database administrator after vellum-service migrate. These
-- NOLOGIN roles are granted to separately provisioned database principals.
BEGIN;
DO $roles$
BEGIN
    IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'vellum_api') THEN
        CREATE ROLE vellum_api NOLOGIN;
    END IF;
    IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'vellum_agent') THEN
        CREATE ROLE vellum_agent NOLOGIN;
    END IF;
    IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'vellum_worker') THEN
        CREATE ROLE vellum_worker NOLOGIN;
    END IF;
    IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'vellum_recovery') THEN
        CREATE ROLE vellum_recovery NOLOGIN;
    END IF;
END
$roles$;
GRANT USAGE ON SCHEMA public TO vellum_api, vellum_agent, vellum_worker;
GRANT SELECT ON memberships, site_operators, printers, revisions, jobs, outbox, attempts, receipts TO vellum_api;
GRANT SELECT (job_id) ON restore_job_holds TO vellum_api, vellum_agent;
GRANT SELECT (singleton, restoring) ON print_grants TO vellum_api;
GRANT INSERT ON revisions, jobs, outbox, audit TO vellum_api;
GRANT SELECT ON agents, agent_printers, agent_certificates, print_grants, jobs, attempts, claim_requests, receipts TO vellum_agent;
GRANT INSERT ON attempts, claim_requests, receipts, audit TO vellum_agent;
GRANT SELECT ON outbox TO vellum_worker;
GRANT SELECT (id, ready_at), UPDATE (ready_at) ON jobs TO vellum_worker;
GRANT UPDATE (failures, due_at, sent_at, failed_at) ON outbox TO vellum_worker;
GRANT INSERT ON failed_messages TO vellum_worker;
GRANT USAGE ON SCHEMA public TO vellum_recovery;
GRANT SELECT ON print_grants, jobs, outbox, attempts, revisions TO vellum_recovery;
GRANT SELECT, INSERT ON restore_epochs TO vellum_recovery;
GRANT SELECT, INSERT, DELETE ON restore_job_holds TO vellum_recovery;
GRANT UPDATE (epoch, journal_ref, journal_operator_id, journal_recorded_at) ON restore_job_holds TO vellum_recovery;
GRANT UPDATE (ready_at) ON jobs TO vellum_recovery;
GRANT INSERT ON restore_recoveries, audit TO vellum_recovery;
COMMIT;

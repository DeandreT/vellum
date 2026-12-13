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
GRANT SELECT (version, success, checksum) ON public._sqlx_migrations TO vellum_api, vellum_agent, vellum_worker;
GRANT SELECT ON memberships, site_operators, printers, revisions, jobs, outbox, attempts, receipts TO vellum_api;
GRANT SELECT ON sites, site_auditors, agents, agent_printers, agent_certificates, audit TO vellum_api;
GRANT INSERT ON memberships, site_operators, agents, agent_printers, agent_certificates TO vellum_api;
GRANT DELETE ON memberships, site_operators, agent_printers, agent_certificates TO vellum_api;
GRANT UPDATE (enabled) ON agents TO vellum_api;
GRANT SELECT (job_id) ON restore_job_holds TO vellum_api, vellum_agent;
GRANT SELECT (singleton, restoring) ON print_grants TO vellum_api;
GRANT INSERT ON revisions, jobs, outbox, audit TO vellum_api;
GRANT SELECT, INSERT ON serial_counters TO vellum_api;
GRANT UPDATE (next_ordinal) ON serial_counters TO vellum_api;
GRANT EXECUTE ON FUNCTION reserve_serials(uuid, uuid, uuid, integer) TO vellum_api;
GRANT SELECT ON production_queues TO vellum_api;
GRANT SELECT, INSERT ON production_jobs, production_records, production_serials, production_instances TO vellum_api;
GRANT SELECT, INSERT ON historical_reprints, historical_reprint_instances TO vellum_api;
GRANT SELECT (epoch, enabled) ON print_grants TO vellum_api;
GRANT SELECT ON agents, agent_printers, printer_stock_profiles TO vellum_api;
GRANT INSERT (id, tenant_id, site_id, agent_id, printer_id, job_id) ON attempts TO vellum_api;
GRANT SELECT, INSERT ON offline_print_grants TO vellum_api;
GRANT SELECT, INSERT ON attempt_dispositions TO vellum_api;
GRANT SELECT ON current_dispositions TO vellum_api;
GRANT SELECT ON agents, agent_printers, agent_certificates, print_grants, jobs, attempts, claim_requests, receipts TO vellum_agent;
GRANT SELECT (job_id, tenant_id, site_id, printer_id, queue_sequence) ON production_jobs TO vellum_agent;
GRANT SELECT ON production_queues TO vellum_agent;
GRANT UPDATE (next_sequence) ON production_queues TO vellum_agent;
GRANT INSERT ON attempts, claim_requests, receipts, audit TO vellum_agent;
GRANT SELECT ON memberships, site_operators, printer_stock_profiles, offline_print_grants TO vellum_agent;
GRANT SELECT (label_id, revision_number, activation) ON production_jobs TO vellum_agent;
GRANT SELECT (job_id, ordinal, serial) ON production_serials TO vellum_agent;
GRANT UPDATE (journal_id, started_unix_ms, finished_unix_ms) ON offline_print_grants TO vellum_agent;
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
GRANT SELECT (id, controlled_releases) ON tenants TO vellum_api;
GRANT SELECT ON release_labels, release_roles, release_versions, retained_publications TO vellum_api;
GRANT SELECT ON operator_orders, operator_lookups TO vellum_api;
GRANT INSERT ON operator_lookups TO vellum_api;
GRANT UPDATE (generation, candidate_number, candidate_stage, reviewer_id, publisher_id, published_number, published_activation)
    ON release_labels TO vellum_api;
GRANT INSERT ON release_versions, retained_publications, release_events TO vellum_api;
GRANT SELECT (tenant_id, id, published_number, published_activation) ON release_labels TO vellum_agent;
GRANT SELECT (tenant_id, label_id, number, revision_id) ON release_versions TO vellum_agent;
GRANT SELECT (tenant_id, id, sha256) ON revisions TO vellum_agent;
GRANT INSERT ON release_schedules TO vellum_api;
GRANT SELECT (id, controlled_releases) ON tenants TO vellum_worker;
GRANT SELECT ON release_labels, release_versions, release_roles, release_schedules, retained_publications TO vellum_worker;
GRANT SELECT (tenant_id, id, sha256) ON revisions TO vellum_worker;
GRANT UPDATE (generation, candidate_number, candidate_stage, reviewer_id, publisher_id, published_number, published_activation)
    ON release_labels TO vellum_worker;
GRANT UPDATE (completed_at, result) ON release_schedules TO vellum_worker;
GRANT INSERT ON retained_publications, release_events TO vellum_worker;
GRANT SELECT ON agent_heartbeats TO vellum_agent;
GRANT SELECT (tenant_id, site_id, agent_id, last_emitted) ON agent_heartbeats TO vellum_api;
GRANT INSERT ON agent_heartbeats TO vellum_agent;
GRANT UPDATE (last_emitted) ON agent_heartbeats TO vellum_agent;
GRANT SELECT ON service_queue_sample TO vellum_worker;
GRANT SELECT (created_at) ON jobs TO vellum_worker;

GRANT SELECT (tenant_id, label_id, generation, actor_id, action, reason, revision_number)
    ON release_events TO vellum_api, vellum_worker;
GRANT SELECT ON release_approval_keys, release_approval_challenges, release_approval_signatures
    TO vellum_api, vellum_worker;
GRANT INSERT ON release_approval_challenges, release_approval_signatures TO vellum_api;
COMMIT;

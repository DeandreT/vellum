CREATE TABLE agent_heartbeats (
    tenant_id uuid NOT NULL,
    site_id uuid NOT NULL,
    agent_id uuid NOT NULL,
    last_emitted timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, site_id, agent_id),
    FOREIGN KEY (tenant_id, site_id, agent_id) REFERENCES agents ON DELETE CASCADE
);

-- The runtime worker can read this aggregate, not tenant- or agent-level rows.
CREATE VIEW service_queue_sample AS
SELECT
    (SELECT count(*) FROM jobs j JOIN outbox o ON o.job_id = j.id
     WHERE o.failed_at IS NULL
       AND NOT EXISTS (SELECT 1 FROM attempts WHERE job_id = j.id)
       AND NOT EXISTS (SELECT 1 FROM restore_job_holds WHERE job_id = j.id)) AS logical_queue_depth,
    (SELECT greatest(0, floor(extract(epoch FROM now() - min(j.created_at))))::bigint
     FROM jobs j JOIN outbox o ON o.job_id = j.id
     LEFT JOIN attempts a ON a.job_id = j.id LEFT JOIN receipts r ON r.attempt_id = a.id
     LEFT JOIN restore_job_holds h ON h.job_id = j.id
     WHERE r.attempt_id IS NULL
       AND (o.failed_at IS NULL OR j.ready_at IS NOT NULL OR h.job_id IS NOT NULL)
     HAVING count(*) > 0) AS oldest_uncompleted_age_seconds,
    (SELECT greatest(0, floor(extract(epoch FROM now() - min(j.created_at))))::bigint
     FROM jobs j JOIN outbox o ON o.job_id = j.id
     WHERE o.sent_at IS NULL AND o.failed_at IS NULL HAVING count(*) > 0) AS oldest_pending_outbox_age_seconds;

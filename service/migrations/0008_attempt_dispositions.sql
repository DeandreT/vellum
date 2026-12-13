-- Append-only operator evidence. An attempt still has exactly one agent receipt.
ALTER TABLE attempts ADD UNIQUE (tenant_id, site_id, job_id, id);
CREATE TABLE attempt_dispositions (
    id uuid PRIMARY KEY,
    tenant_id uuid NOT NULL,
    site_id uuid NOT NULL,
    job_id uuid NOT NULL,
    attempt_id uuid NOT NULL REFERENCES receipts,
    actor_id uuid NOT NULL,
    request_key uuid NOT NULL,
    finding text NOT NULL CHECK (finding IN ('unresolved', 'confirmed_output', 'confirmed_no_output')),
    evidence_ref text NOT NULL CHECK (char_length(evidence_ref) BETWEEN 1 AND 500),
    previous_disposition_id uuid,
    recorded_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    FOREIGN KEY (tenant_id, site_id, job_id, attempt_id) REFERENCES attempts (tenant_id, site_id, job_id, id),
    UNIQUE (tenant_id, actor_id, request_key),
    UNIQUE (attempt_id, id),
    FOREIGN KEY (attempt_id, previous_disposition_id) REFERENCES attempt_dispositions (attempt_id, id),
    UNIQUE NULLS NOT DISTINCT (attempt_id, previous_disposition_id)
);

CREATE VIEW current_dispositions WITH (security_invoker = true) AS
SELECT d.* FROM attempt_dispositions d
WHERE NOT EXISTS (SELECT FROM attempt_dispositions next
                  WHERE next.attempt_id = d.attempt_id AND next.previous_disposition_id = d.id);

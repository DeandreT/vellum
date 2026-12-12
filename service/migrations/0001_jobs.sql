CREATE TABLE tenants (
    id uuid PRIMARY KEY
);

CREATE TABLE sites (
    tenant_id uuid NOT NULL REFERENCES tenants(id),
    id uuid NOT NULL,
    PRIMARY KEY (tenant_id, id)
);

CREATE TABLE printers (
    tenant_id uuid NOT NULL,
    site_id uuid NOT NULL,
    id text NOT NULL CHECK (id ~ '^[A-Za-z0-9._-]{1,64}$'),
    PRIMARY KEY (tenant_id, site_id, id),
    FOREIGN KEY (tenant_id, site_id) REFERENCES sites
);

-- Product roles are independent of the credential issuer and deployment.
CREATE TABLE memberships (
    tenant_id uuid NOT NULL REFERENCES tenants(id),
    subject uuid NOT NULL,
    role text NOT NULL CHECK (role IN ('publish', 'operate')),
    PRIMARY KEY (tenant_id, subject, role)
);

CREATE TABLE site_operators (
    tenant_id uuid NOT NULL,
    site_id uuid NOT NULL,
    subject uuid NOT NULL,
    PRIMARY KEY (tenant_id, site_id, subject),
    FOREIGN KEY (tenant_id, site_id) REFERENCES sites
);

CREATE TABLE agents (
    tenant_id uuid NOT NULL,
    site_id uuid NOT NULL,
    id uuid NOT NULL,
    enabled boolean NOT NULL DEFAULT true,
    PRIMARY KEY (tenant_id, site_id, id),
    FOREIGN KEY (tenant_id, site_id) REFERENCES sites
);

CREATE TABLE agent_printers (
    tenant_id uuid NOT NULL,
    site_id uuid NOT NULL,
    agent_id uuid NOT NULL,
    printer_id text NOT NULL,
    PRIMARY KEY (tenant_id, site_id, agent_id, printer_id),
    FOREIGN KEY (tenant_id, site_id, agent_id) REFERENCES agents,
    FOREIGN KEY (tenant_id, site_id, printer_id) REFERENCES printers
);

CREATE TABLE agent_certificates (
    certificate_sha256 text PRIMARY KEY CHECK (certificate_sha256 ~ '^[a-f0-9]{64}$'),
    principal_id uuid NOT NULL,
    tenant_id uuid NOT NULL,
    site_id uuid NOT NULL,
    agent_id uuid NOT NULL,
    not_after timestamptz NOT NULL,
    FOREIGN KEY (tenant_id, site_id, agent_id) REFERENCES agents
);

-- New deployments and restored copies are disabled until an administrator
-- reconciles the surviving evidence and selects a new grant epoch.
CREATE TABLE print_grants (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    epoch uuid NOT NULL,
    enabled boolean NOT NULL DEFAULT false,
    restoring boolean NOT NULL DEFAULT false
);
INSERT INTO print_grants (epoch) VALUES ('00000000-0000-0000-0000-000000000000');

CREATE TABLE revisions (
    tenant_id uuid NOT NULL REFERENCES tenants(id),
    id uuid NOT NULL,
    sha256 text NOT NULL,
    published_by uuid NOT NULL,
    published_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, sha256)
);

CREATE TABLE jobs (
    id uuid PRIMARY KEY,
    tenant_id uuid NOT NULL,
    site_id uuid NOT NULL,
    printer_id text NOT NULL,
    revision_id uuid NOT NULL,
    requested_by uuid NOT NULL,
    request_key uuid NOT NULL,
    request_sha256 text NOT NULL,
    content_sha256 text NOT NULL,
    content_length bigint NOT NULL CHECK (content_length > 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    ready_at timestamptz,
    UNIQUE (tenant_id, requested_by, request_key),
    UNIQUE (tenant_id, site_id, printer_id, id),
    FOREIGN KEY (tenant_id, site_id, printer_id) REFERENCES printers,
    FOREIGN KEY (tenant_id, revision_id) REFERENCES revisions
);

CREATE INDEX jobs_claim_order ON jobs (tenant_id, site_id, created_at, id) WHERE ready_at IS NOT NULL;

CREATE TABLE outbox (
    job_id uuid PRIMARY KEY REFERENCES jobs,
    due_at timestamptz NOT NULL DEFAULT now(),
    failures integer NOT NULL DEFAULT 0,
    sent_at timestamptz,
    failed_at timestamptz
);

CREATE INDEX outbox_pending ON outbox (due_at, job_id) WHERE sent_at IS NULL AND failed_at IS NULL;

CREATE TABLE failed_messages (
    message_id text PRIMARY KEY,
    reason text NOT NULL CHECK (reason IN ('invalid_job_id', 'missing_job')),
    recorded_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE attempts (
    id uuid PRIMARY KEY,
    tenant_id uuid NOT NULL,
    site_id uuid NOT NULL,
    agent_id uuid NOT NULL,
    printer_id text NOT NULL,
    job_id uuid NOT NULL UNIQUE,
    claimed_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (tenant_id, site_id, agent_id, id),
    FOREIGN KEY (tenant_id, site_id, printer_id, job_id) REFERENCES jobs (tenant_id, site_id, printer_id, id),
    FOREIGN KEY (tenant_id, site_id, agent_id) REFERENCES agents
);

-- A null attempt is a committed empty result, including after a restart.
CREATE TABLE claim_requests (
    tenant_id uuid NOT NULL,
    site_id uuid NOT NULL,
    agent_id uuid NOT NULL,
    request_key uuid NOT NULL,
    attempt_id uuid,
    requested_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, site_id, agent_id, request_key),
    FOREIGN KEY (tenant_id, site_id, agent_id) REFERENCES agents,
    FOREIGN KEY (tenant_id, site_id, agent_id, attempt_id) REFERENCES attempts (tenant_id, site_id, agent_id, id)
);

CREATE TABLE receipts (
    attempt_id uuid PRIMARY KEY REFERENCES attempts,
    outcome text NOT NULL CHECK (outcome IN ('captured', 'accepted', 'uncertain')),
    recorded_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE restore_epochs (
    epoch uuid PRIMARY KEY,
    operator_id uuid NOT NULL,
    evidence_ref text NOT NULL CHECK (char_length(evidence_ref) BETWEEN 1 AND 200),
    database_principal name NOT NULL DEFAULT session_user,
    prepared_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE restore_job_holds (
    job_id uuid PRIMARY KEY REFERENCES jobs,
    epoch uuid NOT NULL REFERENCES restore_epochs,
    journal_ref text CHECK (char_length(journal_ref) BETWEEN 1 AND 200),
    journal_operator_id uuid,
    journal_recorded_at timestamptz
);

CREATE TABLE restore_recoveries (
    job_id uuid NOT NULL REFERENCES jobs,
    epoch uuid NOT NULL REFERENCES restore_epochs,
    operator_id uuid NOT NULL,
    database_principal name NOT NULL DEFAULT session_user,
    evidence_ref text NOT NULL CHECK (char_length(evidence_ref) BETWEEN 1 AND 200),
    recovered_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (job_id, epoch)
);

CREATE TABLE audit (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    tenant_id uuid NOT NULL REFERENCES tenants,
    site_id uuid,
    subject uuid NOT NULL,
    action text NOT NULL,
    object_id uuid NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT now(),
    FOREIGN KEY (tenant_id, site_id) REFERENCES sites
);

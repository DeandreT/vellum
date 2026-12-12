ALTER TABLE tenants ADD COLUMN controlled_releases boolean NOT NULL DEFAULT false;

CREATE TABLE release_labels (
    tenant_id uuid NOT NULL REFERENCES tenants,
    id uuid NOT NULL,
    generation bigint NOT NULL DEFAULT 0 CHECK (generation >= 0),
    candidate_number bigint,
    candidate_stage text CHECK (candidate_stage IN ('draft', 'in_review', 'rejected', 'approved', 'released')),
    reviewer_id uuid,
    publisher_id uuid,
    published_number bigint,
    published_activation bigint CHECK (published_activation > 0),
    retain_history boolean NOT NULL DEFAULT true,
    allow_reprint boolean NOT NULL DEFAULT false,
    PRIMARY KEY (tenant_id, id),
    CHECK ((candidate_number IS NULL) = (candidate_stage IS NULL)),
    CHECK ((published_number IS NULL) = (published_activation IS NULL))
);

CREATE TABLE release_versions (
    tenant_id uuid NOT NULL,
    label_id uuid NOT NULL,
    number bigint NOT NULL CHECK (number > 0),
    revision_id uuid NOT NULL,
    author_id uuid NOT NULL,
    PRIMARY KEY (tenant_id, label_id, number),
    UNIQUE (tenant_id, label_id, revision_id),
    FOREIGN KEY (tenant_id, label_id) REFERENCES release_labels,
    FOREIGN KEY (tenant_id, revision_id) REFERENCES revisions
);

ALTER TABLE release_labels
    ADD FOREIGN KEY (tenant_id, id, candidate_number) REFERENCES release_versions,
    ADD FOREIGN KEY (tenant_id, id, published_number) REFERENCES release_versions;

CREATE TABLE release_roles (
    tenant_id uuid NOT NULL,
    label_id uuid NOT NULL,
    subject uuid NOT NULL,
    role text NOT NULL CHECK (role IN ('author', 'reviewer', 'publisher', 'reprint')),
    PRIMARY KEY (tenant_id, label_id, subject, role),
    FOREIGN KEY (tenant_id, label_id) REFERENCES release_labels
);

CREATE TABLE retained_publications (
    tenant_id uuid NOT NULL,
    label_id uuid NOT NULL,
    number bigint NOT NULL,
    first_activation bigint NOT NULL CHECK (first_activation > 0),
    PRIMARY KEY (tenant_id, label_id, number),
    FOREIGN KEY (tenant_id, label_id, number) REFERENCES release_versions
);

CREATE TABLE release_events (
    tenant_id uuid NOT NULL,
    label_id uuid NOT NULL,
    generation bigint NOT NULL CHECK (generation > 0),
    actor_id uuid NOT NULL,
    action text NOT NULL,
    reason text NOT NULL CHECK (char_length(reason) BETWEEN 1 AND 1000),
    revision_number bigint NOT NULL,
    previous_number bigint,
    previous_activation bigint,
    published_number bigint,
    published_activation bigint,
    recorded_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, label_id, generation),
    FOREIGN KEY (tenant_id, label_id, revision_number) REFERENCES release_versions
);

CREATE TABLE operator_orders (
    tenant_id uuid NOT NULL,
    site_id uuid NOT NULL,
    order_key text NOT NULL CHECK (char_length(order_key) BETWEEN 1 AND 128),
    label_id uuid NOT NULL,
    printer_id text NOT NULL,
    data jsonb NOT NULL,
    PRIMARY KEY (tenant_id, site_id, order_key),
    FOREIGN KEY (tenant_id, label_id) REFERENCES release_labels,
    FOREIGN KEY (tenant_id, site_id, printer_id) REFERENCES printers
);

CREATE TABLE operator_lookups (
    id uuid PRIMARY KEY,
    tenant_id uuid NOT NULL,
    site_id uuid NOT NULL,
    operator_id uuid NOT NULL,
    label_id uuid NOT NULL,
    revision_id uuid NOT NULL,
    publication_proof jsonb NOT NULL,
    printer_id text NOT NULL,
    data jsonb NOT NULL,
    content_sha256 text NOT NULL,
    expires_at timestamptz NOT NULL DEFAULT now() + interval '15 minutes',
    FOREIGN KEY (tenant_id, label_id, revision_id) REFERENCES release_versions (tenant_id, label_id, revision_id),
    FOREIGN KEY (tenant_id, site_id, printer_id) REFERENCES printers
);

CREATE TABLE release_schedules (
    id uuid PRIMARY KEY,
    tenant_id uuid NOT NULL,
    label_id uuid NOT NULL,
    actor_id uuid NOT NULL,
    action text NOT NULL CHECK (action IN ('publish', 'withdraw')),
    expected jsonb NOT NULL,
    reason text NOT NULL CHECK (char_length(reason) BETWEEN 1 AND 1000),
    due_at timestamptz NOT NULL,
    completed_at timestamptz,
    result text CHECK (result IN ('applied', 'refused')),
    FOREIGN KEY (tenant_id, label_id) REFERENCES release_labels,
    CHECK ((completed_at IS NULL) = (result IS NULL))
);

CREATE INDEX release_schedules_due ON release_schedules (due_at, id) WHERE completed_at IS NULL;

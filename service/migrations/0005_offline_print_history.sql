-- Stock assignment changes follow the print-control fence: configure or revoke stock
-- under the same exclusive lock used to change printer/agent assignments.
CREATE TABLE printer_stock_profiles (
    tenant_id uuid NOT NULL,
    site_id uuid NOT NULL,
    printer_id text NOT NULL,
    stock_id text NOT NULL CHECK (stock_id ~ '^[A-Za-z0-9._-]{1,64}$'),
    stock_sha256 text NOT NULL CHECK (stock_sha256 ~ '^[a-f0-9]{64}$'),
    content_format text NOT NULL CHECK (content_format ~ '^[a-z0-9_]{1,24}$'),
    dpi integer NOT NULL CHECK (dpi BETWEEN 1 AND 4800),
    PRIMARY KEY (tenant_id, site_id, printer_id, stock_id, content_format, dpi),
    FOREIGN KEY (tenant_id, site_id, printer_id) REFERENCES printers
);

-- The canonical job owns the request key, reserved serials and exact payload;
-- its preassigned attempt owns the receipt. This row limits custody and
-- preserves the original agent timestamps without a second queue or allocator.
CREATE TABLE offline_print_grants (
    job_id uuid PRIMARY KEY REFERENCES production_jobs (job_id),
    issue_epoch uuid NOT NULL,
    stock_id text NOT NULL CHECK (stock_id ~ '^[A-Za-z0-9._-]{1,64}$'),
    stock_sha256 text NOT NULL CHECK (stock_sha256 ~ '^[a-f0-9]{64}$'),
    not_before_unix_ms bigint NOT NULL CHECK (not_before_unix_ms > 0),
    expires_unix_ms bigint NOT NULL,
    journal_id uuid CHECK (journal_id <> '00000000-0000-0000-0000-000000000000'),
    started_unix_ms bigint,
    finished_unix_ms bigint,
    CHECK (expires_unix_ms > not_before_unix_ms AND expires_unix_ms - not_before_unix_ms <= 3600000),
    CHECK (
        (started_unix_ms IS NULL AND finished_unix_ms IS NULL)
        OR
        (journal_id IS NOT NULL AND started_unix_ms IS NOT NULL AND finished_unix_ms IS NOT NULL
          AND started_unix_ms >= not_before_unix_ms AND started_unix_ms < expires_unix_ms
          AND finished_unix_ms >= started_unix_ms)
    )
);

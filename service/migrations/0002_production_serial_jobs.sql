CREATE TABLE serial_counters (
    tenant_id uuid NOT NULL REFERENCES tenants,
    id uuid NOT NULL,
    label_id uuid NOT NULL,
    serial_field text NOT NULL CHECK (char_length(serial_field) BETWEEN 1 AND 128),
    digits integer NOT NULL CHECK (digits BETWEEN 1 AND 12),
    first_value bigint NOT NULL CHECK (first_value >= 0),
    last_value bigint NOT NULL,
    last_cycle integer NOT NULL DEFAULT 0 CHECK (last_cycle BETWEEN 0 AND 9999),
    next_ordinal bigint NOT NULL,
    imported_next text NOT NULL,
    source_name text NOT NULL CHECK (char_length(source_name) BETWEEN 1 AND 200),
    source_sha256 text NOT NULL CHECK (source_sha256 ~ '^[a-f0-9]{64}$'),
    imported_by uuid NOT NULL,
    imported_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, source_name),
    UNIQUE (tenant_id, id, label_id),
    CHECK (last_value >= first_value AND last_value < 10::bigint ^ digits),
    CHECK (CASE WHEN imported_next ~ '^[0-9]{1,12}$' AND length(imported_next) = digits THEN
        imported_next::bigint BETWEEN first_value AND last_value
        AND next_ordinal BETWEEN imported_next::bigint - first_value
            AND (last_value - first_value + 1) * (last_cycle + 1)
        ELSE false END)
);

-- Called on the job's own transaction, after resolving the idempotency key.
-- PostgreSQL rechecks capacity after acquiring a contended row lock. Returning
-- no row leaves the counter untouched, including on a partial-range shortfall.
CREATE FUNCTION reserve_serials(uuid, uuid, uuid, integer)
RETURNS TABLE (serial_field text, digits integer, first_value bigint,
               last_value bigint, first_ordinal bigint)
LANGUAGE sql VOLATILE
SET search_path = pg_catalog, public
AS $reserve$
    UPDATE public.serial_counters AS c
    SET next_ordinal = c.next_ordinal + $4
    WHERE c.tenant_id = $1 AND c.id = $2 AND c.label_id = $3 AND $4 > 0
      AND c.next_ordinal + $4 <= (c.last_value - c.first_value + 1) * (c.last_cycle + 1)
    RETURNING c.serial_field, c.digits, c.first_value, c.last_value, c.next_ordinal - $4
$reserve$;
REVOKE EXECUTE ON FUNCTION reserve_serials(uuid, uuid, uuid, integer) FROM PUBLIC;

-- Each ordered stream uses an existing authorized printer route. Queue arrival
-- can mark a job ready at any time; it cannot skip the next sequence position.
CREATE TABLE production_queues (
    tenant_id uuid NOT NULL,
    site_id uuid NOT NULL,
    printer_id text NOT NULL,
    next_sequence bigint NOT NULL CHECK (next_sequence > 0),
    PRIMARY KEY (tenant_id, site_id, printer_id),
    FOREIGN KEY (tenant_id, site_id, printer_id) REFERENCES printers
);

CREATE TABLE production_jobs (
    job_id uuid PRIMARY KEY,
    tenant_id uuid NOT NULL,
    site_id uuid NOT NULL,
    printer_id text NOT NULL,
    counter_id uuid NOT NULL,
    label_id uuid NOT NULL,
    revision_number bigint NOT NULL CHECK (revision_number > 0),
    activation bigint NOT NULL CHECK (activation > 0),
    first_ordinal bigint NOT NULL CHECK (first_ordinal >= 0),
    serial_count integer NOT NULL CHECK (serial_count > 0),
    copies_per_serial integer NOT NULL CHECK (copies_per_serial > 0),
    queue_sequence bigint CHECK (queue_sequence > 0 AND queue_sequence < 9223372036854775807),
    ordered_printer_id text GENERATED ALWAYS AS (
        CASE WHEN queue_sequence IS NOT NULL THEN printer_id END
    ) STORED,
    FOREIGN KEY (tenant_id, site_id, printer_id, job_id) REFERENCES jobs (tenant_id, site_id, printer_id, id),
    FOREIGN KEY (tenant_id, counter_id, label_id) REFERENCES serial_counters (tenant_id, id, label_id),
    FOREIGN KEY (tenant_id, site_id, ordered_printer_id) REFERENCES production_queues (tenant_id, site_id, printer_id),
    UNIQUE (tenant_id, site_id, printer_id, queue_sequence)
);

CREATE TABLE production_records (
    job_id uuid NOT NULL REFERENCES production_jobs,
    record_number integer NOT NULL CHECK (record_number > 0),
    record_id text NOT NULL CHECK (char_length(record_id) BETWEEN 1 AND 200),
    original_data jsonb NOT NULL CHECK (jsonb_typeof(original_data) = 'object'),
    PRIMARY KEY (job_id, record_number),
    UNIQUE (job_id, record_id)
);

CREATE TABLE production_serials (
    job_id uuid NOT NULL,
    ordinal bigint NOT NULL CHECK (ordinal >= 0),
    record_number integer NOT NULL,
    serial text NOT NULL,
    payload_offset integer NOT NULL CHECK (payload_offset >= 0),
    payload_length integer NOT NULL CHECK (payload_length > 0),
    payload_sha256 text NOT NULL CHECK (payload_sha256 ~ '^[a-f0-9]{64}$'),
    PRIMARY KEY (job_id, ordinal),
    FOREIGN KEY (job_id, record_number) REFERENCES production_records
);

CREATE TABLE production_instances (
    id uuid PRIMARY KEY,
    job_id uuid NOT NULL,
    ordinal bigint NOT NULL,
    copy_number integer NOT NULL CHECK (copy_number > 0),
    FOREIGN KEY (job_id, ordinal) REFERENCES production_serials,
    UNIQUE (job_id, ordinal, copy_number),
    UNIQUE (job_id, id)
);

-- Granting a new attempt for a selected historical instance never creates a new
-- production allocation. The original receipt and data remain on their job.
CREATE TABLE historical_reprints (
    job_id uuid PRIMARY KEY,
    original_job_id uuid NOT NULL REFERENCES jobs,
    tenant_id uuid NOT NULL,
    site_id uuid NOT NULL,
    printer_id text NOT NULL,
    reason text NOT NULL CHECK (char_length(reason) BETWEEN 1 AND 1000),
    CHECK (job_id <> original_job_id),
    FOREIGN KEY (tenant_id, site_id, printer_id, job_id) REFERENCES jobs (tenant_id, site_id, printer_id, id),
    FOREIGN KEY (tenant_id, site_id, printer_id, original_job_id) REFERENCES jobs (tenant_id, site_id, printer_id, id),
    UNIQUE (job_id, original_job_id)
);

CREATE TABLE historical_reprint_instances (
    job_id uuid NOT NULL,
    original_job_id uuid NOT NULL,
    original_instance_id uuid NOT NULL,
    PRIMARY KEY (job_id, original_instance_id),
    FOREIGN KEY (job_id, original_job_id) REFERENCES historical_reprints (job_id, original_job_id),
    FOREIGN KEY (original_job_id, original_instance_id) REFERENCES production_instances (job_id, id)
);

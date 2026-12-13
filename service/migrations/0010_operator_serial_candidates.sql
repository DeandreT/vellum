-- Only provisioners can bind orders. Existing API privileges are SELECT on
-- orders and SELECT/INSERT (never UPDATE) on immutable lookup snapshots.
ALTER TABLE operator_orders
    ADD COLUMN counter_id uuid,
    ADD FOREIGN KEY (tenant_id, counter_id, label_id)
        REFERENCES serial_counters (tenant_id, id, label_id);

-- A candidate is deliberately not unique: simultaneous previews may agree.
-- Only reserve_serials in the job transaction can consume the ordinal.
ALTER TABLE operator_lookups
    ADD COLUMN counter_id uuid,
    ADD COLUMN candidate_ordinal bigint CHECK (candidate_ordinal >= 0),
    ADD CHECK ((counter_id IS NULL) = (candidate_ordinal IS NULL)),
    ADD FOREIGN KEY (tenant_id, counter_id, label_id)
        REFERENCES serial_counters (tenant_id, id, label_id);

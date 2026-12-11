CREATE ROLE vellum_reader LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION;
ALTER ROLE vellum_reader SET default_transaction_read_only = on;
REVOKE ALL ON SCHEMA public FROM PUBLIC;
CREATE SCHEMA f04;
GRANT USAGE ON SCHEMA f04 TO vellum_reader;

CREATE TABLE f04.erp_item (
    item_id varchar(24) PRIMARY KEY,
    title varchar(100) NOT NULL,
    gtin varchar(14) NOT NULL,
    weight_grams integer NOT NULL,
    active boolean NOT NULL
);
CREATE TABLE f04.wms_carton (
    carton_id varchar(24) PRIMARY KEY,
    item_id varchar(24) NOT NULL,
    sscc varchar(18) NOT NULL,
    quantity integer NOT NULL,
    lot varchar(24) NOT NULL
);
CREATE TABLE f04.mes_order (
    order_id varchar(24) PRIMARY KEY,
    item_id varchar(24) NOT NULL,
    carton_id varchar(24) NOT NULL,
    due date NOT NULL,
    station varchar(24) NOT NULL
);

INSERT INTO f04.erp_item VALUES ('000042', 'Café 📦', '00012345600012', 125, true);
INSERT INTO f04.wms_carton VALUES
    ('CARTON-0042', '000042', '000123456789012343', 2, 'L0042'),
    ('CARTON-0043', '009999', '000123456789012350', 2, 'L0043'),
    ('CARTON-0044', '000042', '000123456789012367', 2, 'L0044'),
    ('CARTON-0045', '000042', '000123456789012374', 0, 'L0045'),
    ('CARTON-0046', '000042', '000123456789012381', 11, 'L0046'),
    ('CARTON-0047', '000042', '000123456789012399', 1, 'L0047'),
    ('CARTON-0048', '000042', '000123456789012404', 1, 'L0048'),
    ('CARTÓN-0049', '000042', '000123456789012411', 1, 'L0049');
INSERT INTO f04.mes_order VALUES
    ('WO-0107', '000042', 'CARTON-0042', '2026-02-03', 'CAPTURE-1'),
    ('WO-0108', '009999', 'CARTON-0043', '2026-02-03', 'CAPTURE-1'),
    ('WO-0109', '000042', 'CARTON-0044', '2026-02-03', 'CAPTURE-1'),
    ('WO-0110', '000042', 'CARTON-0045', '2026-02-03', 'CAPTURE-1'),
    ('WO-0111', '000042', 'CARTON-0046', '2026-02-03', 'CAPTURE-1'),
    ('WO-0112', '000042', 'CARTON-0047', '2026-02-03', 'CAPTURE-1'),
    ('WO-0113', '000042', 'CARTON-0048', '2026-02-03', 'CAPTURE-1'),
    ('WO-0114', '000042', 'CARTON-0048', '2026-02-03', 'CAPTURE-1'),
    ('WO-0115', '000042', 'CARTÓN-0049', '2026-02-03', 'CAPTURE-1');

CREATE VIEW f04.carton_lookup AS
SELECT carton.carton_id, item.item_id, item.title, item.gtin, item.active,
    -- Project no SSCC if the supplied check digit is forged.
    CASE WHEN (
        SELECT sum(substring(carton.sscc, position, 1)::integer *
            CASE WHEN position % 2 = 1 THEN 3 ELSE 1 END)
        FROM generate_series(1, 18) AS position
    ) % 10 = 0 THEN carton.sscc END AS sscc,
    carton.lot,
    CASE WHEN carton.quantity BETWEEN 1 AND 10 THEN carton.quantity END AS units,
    item.weight_grams * carton.quantity AS total_grams,
    work.order_id, work.station, work.due, 1 AS copies,
    current_setting('transaction_read_only')::boolean AS source_read_only,
    TIMESTAMP '2026-02-03 12:00:00' AS unmapped_audit_time
FROM f04.wms_carton AS carton
LEFT JOIN f04.erp_item AS item ON item.item_id = carton.item_id
LEFT JOIN f04.mes_order AS work ON work.carton_id = carton.carton_id AND work.item_id = carton.item_id;

-- A DATE column cannot store February 30. Project malformed upstream text
-- separately to test that the Vellum date binding rejects it.
CREATE VIEW f04.invalid_date AS
SELECT carton_id, item_id, title, gtin, active, sscc, lot, units, total_grams,
    order_id, station, '2026-02-30'::varchar AS due, copies, source_read_only
FROM f04.carton_lookup WHERE carton_id = 'CARTON-0044';

CREATE VIEW f04.iso_date AS
SELECT carton_id, item_id, title, gtin, active, sscc, lot, units, total_grams,
    order_id, station, due::varchar AS due, copies, source_read_only
FROM f04.carton_lookup;

CREATE VIEW f04.missing_columns AS
SELECT carton_id, copies FROM f04.carton_lookup;

CREATE VIEW f04.shift_lookup AS
SELECT *, 'SHIFT-42'::varchar AS shift_id FROM f04.carton_lookup
WHERE carton_id IN ('CARTÓN-0049', 'CARTON-0043');

CREATE VIEW f04.long_title AS
SELECT variant.carton_id, source.item_id, repeat('a', variant.width) AS title,
    source.gtin, source.active, source.sscc, source.lot, source.units,
    source.total_grams, source.order_id, source.station, source.due, source.copies,
    source.source_read_only
FROM f04.carton_lookup AS source
CROSS JOIN (VALUES ('CARTON-0050'::varchar, 40960), ('CARTON-0051'::varchar, 65537))
    AS variant(carton_id, width)
WHERE source.carton_id = 'CARTON-0042';

GRANT SELECT ON f04.carton_lookup, f04.invalid_date, f04.iso_date, f04.missing_columns,
    f04.shift_lookup, f04.long_title TO vellum_reader;

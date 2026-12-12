-- Read-only definition of the required VellumF04.f04.carton_lookup view.
-- UTF-8. The station runner never sends this file to SQL Server.
WITH erp_item(item_id, title, gtin, weight_grams, active) AS (
    SELECT '000042', N'Café 📦', '00012345600012', 125, CAST(1 AS bit)
), wms_carton(carton_id, item_id, sscc, quantity, lot, shift_id) AS (
    SELECT N'CARTON-0042', '000042', '000123456789012343', 2, 'L0042', 'SHIFT-41'
    UNION ALL SELECT N'CARTON-0043', '009999', '000123456789012350', 2, 'L0043', 'SHIFT-42'
    UNION ALL SELECT N'CARTON-0045', '000042', '000123456789012374', 0, 'L0045', 'SHIFT-42'
    UNION ALL SELECT N'CARTON-0046', '000042', '000123456789012381', 11, 'L0046', 'SHIFT-42'
    UNION ALL SELECT N'CARTON-0048', '000042', '000123456789012404', 1, 'L0048', 'SHIFT-43'
    UNION ALL SELECT N'CARTÓN-0049', '000042', '000123456789012411', 1, 'L0049', 'SHIFT-42'
), mes_order(order_id, item_id, carton_id) AS (
    SELECT 'WO-0107', '000042', N'CARTON-0042'
    UNION ALL SELECT 'WO-0108', '009999', N'CARTON-0043'
    UNION ALL SELECT 'WO-0110', '000042', N'CARTON-0045'
    UNION ALL SELECT 'WO-0111', '000042', N'CARTON-0046'
    UNION ALL SELECT 'WO-0113', '000042', N'CARTON-0048'
    UNION ALL SELECT 'WO-0114', '000042', N'CARTON-0048'
    UNION ALL SELECT 'WO-0115', '000042', N'CARTÓN-0049'
)
SELECT c.carton_id, c.shift_id, i.item_id, i.title, i.gtin, i.active, c.sscc, c.lot,
    CASE WHEN c.quantity BETWEEN 1 AND 10 THEN c.quantity END AS units,
    i.weight_grams * c.quantity AS total_grams, m.order_id,
    'CAPTURE-1' AS station, CAST('2026-02-03' AS date) AS due, 1 AS copies
FROM wms_carton AS c
LEFT JOIN erp_item AS i ON i.item_id = c.item_id
LEFT JOIN mes_order AS m ON m.carton_id = c.carton_id AND m.item_id = c.item_id

SELECT
    carton.carton_id,
    item.item_id,
    item.title,
    item.gtin,
    CASE item.active WHEN 1 THEN 'true' WHEN 0 THEN 'false' END AS active,
    carton.sscc,
    carton.lot,
    CASE WHEN carton.quantity BETWEEN 1 AND 10 THEN carton.quantity END AS units,
    item.weight_grams * carton.quantity AS total_grams,
    work.order_id,
    work.station,
    work.due,
    1 AS copies
FROM wms_carton AS carton
LEFT JOIN erp_item AS item
    ON item.item_id = carton.item_id
LEFT JOIN mes_order AS work
    ON work.carton_id = carton.carton_id AND work.item_id = carton.item_id
WHERE :carton_id = '' OR carton.carton_id = :carton_id
ORDER BY carton.carton_id, work.order_id;

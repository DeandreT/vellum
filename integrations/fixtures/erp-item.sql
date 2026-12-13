SELECT requested.item_id, item.title, item.gtin, item.weight_grams,
       CASE item.active WHEN 1 THEN 'true' WHEN 0 THEN 'false' END AS active,
       1 AS copies
FROM (SELECT :item_id AS item_id) AS requested
LEFT JOIN erp_item AS item ON item.item_id = requested.item_id;

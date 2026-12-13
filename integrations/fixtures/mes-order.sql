SELECT requested.order_id, work.item_id, work.carton_id, work.station, work.due,
       1 AS copies
FROM (SELECT :order_id AS order_id) AS requested
LEFT JOIN mes_order AS work ON work.order_id = requested.order_id;

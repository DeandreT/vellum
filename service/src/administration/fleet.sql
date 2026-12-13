-- Scope each source independently: unassigned and retired rows must survive.
-- Keep raw attempt rows even after a finding resolves the operational count.
WITH evidence AS (
    SELECT a.id, a.agent_id, a.printer_id, a.claimed_at,
           r.outcome IS NOT NULL AS uncertain, g.job_id IS NOT NULL AS offline,
           (r.attempt_id IS NULL OR (r.outcome = 'uncertain' AND NOT EXISTS (
               SELECT FROM public.current_dispositions d
               WHERE (d.tenant_id,d.site_id,d.job_id,d.attempt_id) = (a.tenant_id,a.site_id,a.job_id,a.id)
                 AND d.finding IN ('confirmed_output','confirmed_no_output')
           ))) AS needs_reconciliation
    FROM attempts a
    LEFT JOIN receipts r ON r.attempt_id = a.id
    LEFT JOIN offline_print_grants g ON g.job_id = a.job_id
    WHERE a.tenant_id = $1 AND a.site_id = $2
      AND (r.attempt_id IS NULL OR r.outcome = 'uncertain')
), fleet AS (
    SELECT 'agent:' || a.id AS position,
           jsonb_build_object(
               'kind', 'agent', 'agent_id', a.id, 'enabled', a.enabled,
               'enrollment_available', EXISTS (
                   SELECT FROM agent_certificates c
                   WHERE (c.tenant_id, c.site_id, c.agent_id) = (a.tenant_id, a.site_id, a.id)
                     AND c.not_after > now()
               ),
               'last_contact', h.last_emitted,
               'contact', CASE WHEN h.last_emitted IS NULL THEN 'never'
                               WHEN h.last_emitted >= now() - interval '5 minutes' THEN 'recent'
                               ELSE 'stale' END,
               'needs_reconciliation', coalesce(p.total, 0)
           ) AS item
    FROM agents a
    LEFT JOIN agent_heartbeats h ON (h.tenant_id, h.site_id, h.agent_id) = (a.tenant_id, a.site_id, a.id)
    LEFT JOIN (SELECT agent_id, count(*) AS total FROM evidence WHERE needs_reconciliation GROUP BY agent_id) p ON p.agent_id = a.id
    WHERE a.tenant_id = $1 AND a.site_id = $2
    UNION ALL
    SELECT 'printer:' || id, jsonb_build_object('kind', 'printer', 'printer_id', id)
    FROM printers WHERE tenant_id = $1 AND site_id = $2
    UNION ALL
    SELECT 'assignment:' || agent_id || ':' || printer_id,
           jsonb_build_object('kind', 'assignment', 'agent_id', agent_id, 'printer_id', printer_id)
    FROM agent_printers WHERE tenant_id = $1 AND site_id = $2
    UNION ALL
    SELECT 'attempt:' || id,
           jsonb_build_object('kind', 'attempt', 'attempt_id', id, 'agent_id', agent_id,
               'printer_id', printer_id, 'claimed_at', claimed_at, 'offline', offline,
               'state', CASE WHEN uncertain THEN 'uncertain' ELSE 'awaiting_receipt' END)
    FROM evidence
)
SELECT position, item FROM fleet
WHERE position COLLATE "C" > $3
ORDER BY position COLLATE "C" LIMIT $4

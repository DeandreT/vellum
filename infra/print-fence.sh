#!/usr/bin/env bash
set -euo pipefail

action=${1:?Usage: print-fence.sh status|close|rotate|begin-restore|check|open|check-restore|open-restore EXPECTED_EPOCH [NEW_EPOCH]}
expected=${2:-}
new=${3:-}
activation=${VELLUM_RESTORE_ACTIVATION_EPOCH:-}
uuid='^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$'
nil=00000000-0000-0000-0000-000000000000
export PGCONNECT_TIMEOUT=10
export PGSSLMODE=verify-full
export PGSSLROOTCERT="${PGSSLROOTCERT:-system}"
export PGDATABASE=vellum
: "${PGHOST:?Use the verified PostgreSQL hostname}"
: "${PGUSER:?Use the separate print control principal}"
[[ -z $activation || ( $activation =~ $uuid && $activation != "$nil" ) ]]

case "$action" in
  status) ;;
  close|check|open|check-restore|open-restore)
    [[ $expected =~ $uuid && -z $new ]]
    [[ $action == close || $action == check || $expected != "$nil" ]]
    ;;
  rotate|begin-restore)
    [[ $expected =~ $uuid && $new =~ $uuid && $new != "$expected" && $new != "$nil" ]]
    ;;
  *) exit 2 ;;
esac

# Values are passed as quoted psql variables. No job, attempt or label data goes to stdout.
# Close commits separately: an unresolved attempt must never undo a successful close.
psql -X --no-password -qAt -v ON_ERROR_STOP=1 -v expected="$expected" -v new="$new" \
  -v activation="$activation" -v activated="$([[ -n $activation ]] && printf true || printf false)" \
  -v close="$([[ $action == close ]] && printf true || printf false)" \
  -v rotate="$([[ $action == rotate ]] && printf true || printf false)" \
  -v begin_restore="$([[ $action == begin-restore ]] && printf true || printf false)" \
  -v check="$([[ $action == check || $action == check-restore ]] && printf true || printf false)" \
  -v open="$([[ $action == open || $action == open-restore ]] && printf true || printf false)" \
  -v restore="$([[ $action == check-restore || $action == open-restore ]] && printf true || printf false)" <<'SQL'
BEGIN;
SET LOCAL lock_timeout = '15s';
SET LOCAL statement_timeout = '30s';
SELECT pg_advisory_xact_lock(48173905) AS fence_lock \gset
\if :activated
  SELECT epoch AS recorded_activation FROM public.restore_epochs
  WHERE epoch = :'activation'::uuid AND EXISTS (
    SELECT 1 FROM public.print_grants WHERE singleton AND NOT restoring
  )
  \gset
\endif
\set restore_open false
\if :restore
  SELECT (:open AND EXISTS (SELECT 1 FROM public.print_grants WHERE singleton
    AND epoch = :'expected'::uuid AND enabled AND NOT restoring)) AS restore_open \gset
  SELECT epoch AS prepared_restore_epoch
  FROM public.restore_epochs
  WHERE epoch = :'expected'::uuid
    AND (:'restore_open'::boolean OR NOT EXISTS (
      SELECT 1 FROM public.jobs j
      WHERE NOT EXISTS (SELECT 1 FROM public.attempts a WHERE a.job_id = j.id)
        AND NOT EXISTS (SELECT 1 FROM public.restore_job_holds h WHERE h.job_id = j.id)
        AND NOT EXISTS (SELECT 1 FROM public.restore_recoveries r
          WHERE r.job_id = j.id AND r.epoch = :'expected'::uuid)
    ))
  \gset
\endif
\if :close
  UPDATE public.print_grants SET enabled = false
  WHERE singleton AND epoch = :'expected'::uuid
  RETURNING epoch AS closed_epoch \gset
\elif :begin_restore
  WITH changed AS (
    UPDATE public.print_grants SET epoch = :'new'::uuid, enabled = false, restoring = true
    WHERE singleton AND epoch = :'expected'::uuid AND NOT restoring
    RETURNING epoch
  )
  SELECT epoch AS restore_epoch FROM changed
  UNION ALL
  SELECT epoch FROM public.print_grants
  WHERE singleton AND epoch = :'new'::uuid AND restoring AND NOT enabled
    AND NOT EXISTS (SELECT 1 FROM changed)
  \gset
\elif :rotate
  UPDATE public.print_grants SET epoch = :'new'::uuid
  WHERE singleton AND epoch = :'expected'::uuid AND NOT enabled AND NOT restoring
    AND NOT EXISTS (SELECT 1 FROM public.attempts a
      WHERE NOT EXISTS (SELECT 1 FROM public.receipts r WHERE r.attempt_id = a.id))
  RETURNING epoch AS rotated_epoch \gset
\elif :check
  SELECT epoch AS checked_epoch FROM public.print_grants
  WHERE singleton AND epoch = :'expected'::uuid AND NOT enabled AND restoring = :restore
    AND NOT EXISTS (SELECT 1 FROM public.attempts a
      WHERE NOT EXISTS (SELECT 1 FROM public.receipts r WHERE r.attempt_id = a.id))
  \gset
\elif :open
  \if :restore_open
    -- Retry ingress attachment after an already-committed release of this exact epoch.
  \else
    UPDATE public.print_grants SET enabled = true, restoring = false
    WHERE singleton AND epoch = :'expected'::uuid AND NOT enabled AND restoring = :restore
      AND NOT EXISTS (SELECT 1 FROM public.attempts a
        WHERE NOT EXISTS (SELECT 1 FROM public.receipts r WHERE r.attempt_id = a.id))
    RETURNING epoch AS opened_epoch \gset
  \endif
\endif
SELECT json_build_object(
  'epoch', epoch, 'enabled', enabled, 'restoring', restoring, 'unresolved_attempts',
  (SELECT count(*) FROM public.attempts a
   WHERE NOT EXISTS (SELECT 1 FROM public.receipts r WHERE r.attempt_id = a.id))
)
FROM public.print_grants WHERE singleton;
COMMIT;
SQL

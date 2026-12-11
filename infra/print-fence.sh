#!/usr/bin/env bash
set -euo pipefail

action=${1:?Usage: print-fence.sh status|close|rotate|check|open EXPECTED_EPOCH [NEW_EPOCH]}
expected=${2:-}
new=${3:-}
uuid='^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$'
nil=00000000-0000-0000-0000-000000000000
export PGCONNECT_TIMEOUT=10
export PGSSLMODE=verify-full
export PGSSLROOTCERT="${PGSSLROOTCERT:-system}"
export PGDATABASE=vellum
: "${PGHOST:?Use the verified PostgreSQL hostname}"
: "${PGUSER:?Use the separate print control principal}"

case "$action" in
  status) ;;
  close|check|open)
    [[ $expected =~ $uuid && -z $new ]]
    [[ $action != open || $expected != "$nil" ]]
    ;;
  rotate)
    [[ $expected =~ $uuid && $new =~ $uuid && $new != "$expected" && $new != "$nil" ]]
    ;;
  *) exit 2 ;;
esac

# Values are passed as quoted psql variables. No job, attempt or label data goes to stdout.
# Close commits separately: an unresolved attempt must never undo a successful close.
psql -X --no-password -qAt -v ON_ERROR_STOP=1 -v expected="$expected" -v new="$new" \
  -v close="$([[ $action == close ]] && printf true || printf false)" \
  -v rotate="$([[ $action == rotate ]] && printf true || printf false)" \
  -v check="$([[ $action == check ]] && printf true || printf false)" \
  -v open="$([[ $action == open ]] && printf true || printf false)" <<'SQL'
BEGIN;
SET LOCAL lock_timeout = '15s';
SET LOCAL statement_timeout = '30s';
SELECT pg_advisory_xact_lock(48173905) AS fence_lock \gset
\if :close
  UPDATE public.print_grants SET enabled = false
  WHERE singleton AND epoch = :'expected'::uuid
  RETURNING epoch AS closed_epoch \gset
\elif :rotate
  UPDATE public.print_grants SET epoch = :'new'::uuid
  WHERE singleton AND epoch = :'expected'::uuid AND NOT enabled
    AND NOT EXISTS (SELECT 1 FROM public.attempts a
      WHERE NOT EXISTS (SELECT 1 FROM public.receipts r WHERE r.attempt_id = a.id))
  RETURNING epoch AS rotated_epoch \gset
\elif :check
  SELECT epoch AS checked_epoch FROM public.print_grants
  WHERE singleton AND epoch = :'expected'::uuid AND NOT enabled
    AND NOT EXISTS (SELECT 1 FROM public.attempts a
      WHERE NOT EXISTS (SELECT 1 FROM public.receipts r WHERE r.attempt_id = a.id))
  \gset
\elif :open
  UPDATE public.print_grants SET enabled = true
  WHERE singleton AND epoch = :'expected'::uuid AND NOT enabled
    AND NOT EXISTS (SELECT 1 FROM public.attempts a
      WHERE NOT EXISTS (SELECT 1 FROM public.receipts r WHERE r.attempt_id = a.id))
  RETURNING epoch AS opened_epoch \gset
\endif
SELECT json_build_object(
  'epoch', epoch, 'enabled', enabled, 'unresolved_attempts',
  (SELECT count(*) FROM public.attempts a
   WHERE NOT EXISTS (SELECT 1 FROM public.receipts r WHERE r.attempt_id = a.id))
)
FROM public.print_grants WHERE singleton;
COMMIT;
SQL

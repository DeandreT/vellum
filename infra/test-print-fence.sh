#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
schema=${1:-}
pg_bin=$(pg_config --bindir)
export PATH="$pg_bin:$PATH"
temp=$(mktemp -d)
cleanup() {
  pg_ctl -D "$temp/data" -m fast -w stop >/dev/null 2>&1 || true
  rm -r -- "$temp"
}
trap cleanup EXIT

initdb -D "$temp/data" --no-locale --auth-local=trust --auth-host=trust >/dev/null
openssl req -x509 -newkey rsa:2048 -sha256 -nodes -days 1 \
  -subj '/CN=localhost' -addext 'subjectAltName=DNS:localhost' \
  -keyout "$temp/data/server.key" -out "$temp/data/server.crt" 2>/dev/null
chmod 0600 "$temp/data/server.key"
export PGPORT
PGPORT=$(python3 - <<'PY'
import socket
with socket.socket() as sock:
    sock.bind(("127.0.0.1", 0))
    print(sock.getsockname()[1])
PY
)
pg_ctl -D "$temp/data" -l "$temp/postgres.log" \
  -o "-k '$temp' -p $PGPORT -c listen_addresses=127.0.0.1 -c ssl=on" -w start >/dev/null
export PGHOST=localhost PGHOSTADDR=127.0.0.1 PGUSER
PGUSER=$(id -un)
export PGSSLROOTCERT="$temp/data/server.crt" PGSSLMODE=verify-full
createdb vellum
export PGDATABASE=vellum

seed=00000000-0000-0000-0000-000000000000
old=00000000-0000-4000-8000-000000000001
next=00000000-0000-4000-8000-000000000002
if [[ -n $schema ]]; then
  psql -Xq -v ON_ERROR_STOP=1 -f "$schema"
else
  psql -Xq -v ON_ERROR_STOP=1 <<'SQL'
CREATE TABLE print_grants (singleton boolean PRIMARY KEY CHECK (singleton), epoch uuid NOT NULL, enabled boolean NOT NULL);
INSERT INTO print_grants VALUES (true, '00000000-0000-0000-0000-000000000000', false);
CREATE TABLE attempts (id uuid PRIMARY KEY, tenant_id uuid, site_id uuid, agent_id uuid, printer_id text, job_id uuid);
CREATE TABLE receipts (attempt_id uuid PRIMARY KEY REFERENCES attempts);
SQL
fi

psql -Xq -v ON_ERROR_STOP=1 -c 'CREATE ROLE fixture_fence LOGIN' -c 'CREATE ROLE fixture_agent LOGIN' \
  -c 'GRANT SELECT ON print_grants TO fixture_agent'
psql -Xq -v ON_ERROR_STOP=1 -v fence_role=fixture_fence -f "$root/infra/print-fence-grants.sql"
fence() { PGUSER=fixture_fence bash "$root/infra/print-fence.sh" "$@"; }
expect_failure() {
  if "$@" >/dev/null 2>&1; then
    printf 'Unexpected success: %s\n' "$*" >&2
    exit 1
  fi
}
fence status | jq -e --arg epoch "$seed" '.epoch == $epoch and .enabled == false'
expect_failure env PGHOST=wrong-host.invalid bash "$root/infra/print-fence.sh" status
expect_failure fence open "$seed"
expect_failure env PGUSER=fixture_agent psql -Xq -v ON_ERROR_STOP=1 -c 'UPDATE print_grants SET enabled = true'
expect_failure env PGUSER=fixture_fence psql -Xq -v ON_ERROR_STOP=1 -c 'DELETE FROM print_grants'
fence rotate "$seed" "$old" | jq -e --arg epoch "$old" '.epoch == $epoch and .enabled == false'
fence open "$old" | jq -e '.enabled == true'
expect_failure fence rotate "$old" "$next"
expect_failure fence close "$seed"

# Simulate the committed result of an agent holding the shared advisory lock.
# The actual service migration checks foreign keys; suppress triggers for only
# this synthetic attempt in this fixture's private database.
psql -Xq -v ON_ERROR_STOP=1 <<'SQL'
BEGIN;
SELECT pg_advisory_xact_lock_shared(48173905);
SET LOCAL session_replication_role = replica;
INSERT INTO attempts (id, tenant_id, site_id, agent_id, printer_id, job_id)
SELECT uid, uid, uid, uid, 'capture', uid
FROM (VALUES ('00000000-0000-4000-8000-000000000099'::uuid)) AS fixture(uid);
COMMIT;
SQL
fence close "$old" | jq -e '.enabled == false and .unresolved_attempts == 1'
expect_failure fence rotate "$old" "$next"
expect_failure fence open "$old"
fence status | jq -e --arg epoch "$old" '.epoch == $epoch and .enabled == false'
if [[ -n $schema ]]; then
  psql -Xq -v ON_ERROR_STOP=1 -c "INSERT INTO receipts (attempt_id, outcome) VALUES ('00000000-0000-4000-8000-000000000099', 'uncertain')"
else
  psql -Xq -v ON_ERROR_STOP=1 -c "INSERT INTO receipts VALUES ('00000000-0000-4000-8000-000000000099')"
fi
fence rotate "$old" "$next" | jq -e --arg epoch "$next" '.epoch == $epoch and .enabled == false'
expect_failure fence open "$old"
fence check "$next" | jq -e '.enabled == false and .unresolved_attempts == 0'
fence open "$next" | jq -e '.enabled == true'

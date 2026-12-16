#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
database=vellum
review=false
if [[ ${1:-} == --review ]]; then
  # The signed API fixture has its own empty database and separate runtime roles.
  # Finish it (including cleanup) before starting the normal PostgreSQL/Floci run.
  shift
  if [[ -v VELLUM_HANDOFF_AGENT_BIN || -v VELLUM_ROUTE_FIXTURE ]]; then
    echo 'Review requires the standard carton fixture' >&2
    exit 2
  fi
  bash "${BASH_SOURCE[0]}" --admin-only "$@"
  review=true
elif [[ ${1:-} == --admin-only ]]; then
  if [[ -v VELLUM_HANDOFF_AGENT_BIN ]]; then
    echo 'Restricted handoff cannot run with --admin-only' >&2
    exit 2
  fi
  database=vellum_admin_fixture
  shift
fi
floci_image=floci/floci-az@sha256:11577854fe665699408cf9c707b8fc8f822def9bf8c876b7db676a77cccb955f # 0.18.0 linux/amd64
postgres_image=postgres@sha256:a6d31f853205ce20d399df4e33a0b4c715672f232f4ee7440499747e6e02c126 # 17.7-alpine linux/amd64
floci=
postgres=
fixture=$(mktemp -d)
cleanup() {
  if [[ -n "$floci" ]]; then docker rm -fv "$floci" >/dev/null; fi
  if [[ -n "$postgres" ]]; then docker rm -fv "$postgres" >/dev/null; fi
  rm -f "$fixture/ca.pem" "$fixture/ca.key" "$fixture/postgres.csr" "$fixture/postgres.pem" "$fixture/postgres.key"
  rmdir "$fixture"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

if [[ $database == vellum ]]; then
  floci=$(docker run -d -p 127.0.0.1::4577 "$floci_image")
fi
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj '/CN=Vellum fixture CA' \
  -keyout "$fixture/ca.key" -out "$fixture/ca.pem" 2>/dev/null
openssl req -new -newkey rsa:2048 -nodes -subj '/CN=localhost' \
  -keyout "$fixture/postgres.key" -out "$fixture/postgres.csr" 2>/dev/null
openssl x509 -req -days 1 -set_serial 1 -in "$fixture/postgres.csr" \
  -CA "$fixture/ca.pem" -CAkey "$fixture/ca.key" -out "$fixture/postgres.pem" \
  -extfile <(printf 'basicConstraints=critical,CA:FALSE\nsubjectAltName=DNS:localhost\nextendedKeyUsage=serverAuth\n')
pg_token=$(openssl rand -hex 32)
postgres=$(docker run -d -p 127.0.0.1::5432 -e POSTGRES_PASSWORD="$pg_token" -e POSTGRES_DB="$database" \
  -v "$fixture:/fixture:ro" --entrypoint sh "$postgres_image" -ec '
    install -m 600 -o postgres -g postgres /fixture/postgres.key /tmp/vellum.key
    install -m 644 /fixture/postgres.pem /tmp/vellum.pem
    exec docker-entrypoint.sh postgres -c ssl=on -c ssl_cert_file=/tmp/vellum.pem -c ssl_key_file=/tmp/vellum.key')
pg_address=$(docker port "$postgres" 5432/tcp)
if [[ $database == vellum_admin_fixture ]]; then
  export VELLUM_TEST_ADMIN_DATABASE_URL="postgresql://postgres:$pg_token@$pg_address/$database?sslmode=disable"
  cargo test --locked --manifest-path "$root/service/Cargo.toml" "$@" --lib \
    administration::tests::enterprise_administration_over_http -- --exact --include-ignored
  exit
fi
export DATABASE_URL="postgresql://postgres:$pg_token@$pg_address/vellum?sslmode=disable"
export VELLUM_TEST_IDENTITY_TOKEN="$pg_token"
export VELLUM_TEST_POSTGRES_CONTAINER="$postgres"
export VELLUM_TLS_DATABASE_URL="postgresql://postgres@localhost:${pg_address##*:}/vellum?sslrootcert=$fixture/ca.pem"
address=$(docker port "$floci" 4577/tcp)
export VELLUM_BLOB_URL="http://$address/carton/revisions"
export VELLUM_QUEUE_URL="http://$address/carton-queue/jobs"
export VELLUM_MODE=local
run_tests() {
  cargo test --locked --manifest-path "$root/service/Cargo.toml" "$@" -- \
  --include-ignored --nocapture --skip administration::tests::enterprise_administration_over_http \
  --skip administration::tests::fleet::site_fleet_over_http
}
if [[ $review == true ]]; then
  run_tests "$@" | awk '
    { print; fflush() }
    /^LABEL_REVIEW_HTTP_OK$/ { proofs++ }
    END { if (proofs != 1) { print "Expected one complete HTTP review fixture" > "/dev/stderr"; exit 1 } }
  '
elif [[ -v VELLUM_HANDOFF_AGENT_BIN ]]; then
  # A Cargo target or name filter can succeed with zero matching tests.
  run_tests "$@" | awk '
    { print; fflush() }
    /^Restricted and unattended offline captures reconciled once each: / { proofs++ }
    END { if (proofs != 1) { print "Expected one restricted handoff proof" > "/dev/stderr"; exit 1 } }
  '
else
  run_tests "$@"
fi

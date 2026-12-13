#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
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

floci=$(docker run -d -p 127.0.0.1::4577 "$floci_image")
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj '/CN=Vellum fixture CA' \
  -keyout "$fixture/ca.key" -out "$fixture/ca.pem" 2>/dev/null
openssl req -new -newkey rsa:2048 -nodes -subj '/CN=localhost' \
  -keyout "$fixture/postgres.key" -out "$fixture/postgres.csr" 2>/dev/null
openssl x509 -req -days 1 -set_serial 1 -in "$fixture/postgres.csr" \
  -CA "$fixture/ca.pem" -CAkey "$fixture/ca.key" -out "$fixture/postgres.pem" \
  -extfile <(printf 'basicConstraints=critical,CA:FALSE\nsubjectAltName=DNS:localhost\nextendedKeyUsage=serverAuth\n')
pg_token=$(openssl rand -hex 32)
postgres=$(docker run -d -p 127.0.0.1::5432 -e POSTGRES_PASSWORD="$pg_token" -e POSTGRES_DB=vellum \
  -v "$fixture:/fixture:ro" --entrypoint sh "$postgres_image" -ec '
    install -m 600 -o postgres -g postgres /fixture/postgres.key /tmp/vellum.key
    install -m 644 /fixture/postgres.pem /tmp/vellum.pem
    exec docker-entrypoint.sh postgres -c ssl=on -c ssl_cert_file=/tmp/vellum.pem -c ssl_key_file=/tmp/vellum.key')
pg_address=$(docker port "$postgres" 5432/tcp)
export DATABASE_URL="postgresql://postgres:$pg_token@$pg_address/vellum?sslmode=disable"
export VELLUM_TEST_IDENTITY_TOKEN="$pg_token"
export VELLUM_TEST_POSTGRES_CONTAINER="$postgres"
export VELLUM_TLS_DATABASE_URL="postgresql://postgres@localhost:${pg_address##*:}/vellum?sslrootcert=$fixture/ca.pem"
address=$(docker port "$floci" 4577/tcp)
export VELLUM_BLOB_URL="http://$address/carton/revisions"
export VELLUM_QUEUE_URL="http://$address/carton-queue/jobs"
export VELLUM_MODE=local
cargo test --locked --manifest-path "$root/service/Cargo.toml" "$@" -- --include-ignored --nocapture

#!/usr/bin/env bash
set -euo pipefail

image=${1:?Usage: smoke-image.sh IMAGE [CONTAINER_RUNTIME [RUNTIME_OPTIONS...]]}
shift
runtime=("$@")
if (( ${#runtime[@]} == 0 )); then runtime=(docker); fi
pg_bin=$(pg_config --bindir)
export PATH="$pg_bin:$PATH"
temp=$(mktemp -d)
api=
cleanup() {
  if [[ -n $api ]]; then "${runtime[@]}" rm -f "$api" >/dev/null; fi
  pg_ctl -D "$temp/data" -m fast -w stop >/dev/null 2>&1 || true
  rm -r -- "$temp"
}
trap cleanup EXIT

python3 - <<'PY' > "$temp/ports"
import socket
with socket.socket() as db, socket.socket() as api:
    db.bind(("127.0.0.1", 0))
    api.bind(("127.0.0.1", 0))
    print(db.getsockname()[1], api.getsockname()[1])
PY
read -r pg_port api_port < "$temp/ports"
token=$(openssl rand -hex 32)
login=$(id -un)
printf '%s\n' "$token" > "$temp/pw"
initdb -D "$temp/data" --no-locale --auth-local=trust --auth-host=scram-sha-256 --pwfile="$temp/pw" >/dev/null
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj '/CN=Vellum image fixture CA' \
  -keyout "$temp/ca.key" -out "$temp/ca.crt" 2>/dev/null
openssl req -new -newkey rsa:2048 -nodes -subj '/CN=127.0.0.1' \
  -keyout "$temp/data/server.key" -out "$temp/server.csr" 2>/dev/null
openssl x509 -req -days 1 -set_serial 1 -in "$temp/server.csr" -CA "$temp/ca.crt" \
  -CAkey "$temp/ca.key" -out "$temp/data/server.crt" \
  -extfile <(printf 'basicConstraints=critical,CA:FALSE\nsubjectAltName=IP:127.0.0.1\nextendedKeyUsage=serverAuth\n')
chmod 0600 "$temp/data/server.key"
chmod 0644 "$temp/ca.crt"
pg_ctl -D "$temp/data" -l "$temp/postgres.log" \
  -o "-k '$temp' -p $pg_port -c listen_addresses=127.0.0.1 -c ssl=on" -w start >/dev/null
createdb -h "$temp" -p "$pg_port" vellum

export DATABASE_URL="postgresql://$login:$token@127.0.0.1:$pg_port/vellum?sslmode=verify-full&sslrootcert=/run/vellum-fixture-ca.crt"
export VELLUM_MODE=local
ca_mount="$temp/ca.crt:/run/vellum-fixture-ca.crt:ro"
"${runtime[@]}" run --rm --network host -v "$ca_mount" -e VELLUM_MODE -e DATABASE_URL "$image" migrate
[[ $(psql -XqAt -h "$temp" -p "$pg_port" -d vellum -c 'SELECT enabled FROM public.print_grants') == f ]]

export VELLUM_LISTEN="127.0.0.1:$api_port"
export VELLUM_STUDIO_DIST=/app/studio
export VELLUM_BLOB_URL=http://127.0.0.1:1/capture/artifacts
export VELLUM_QUEUE_URL=http://127.0.0.1:1/capture/jobs
identity=$(openssl rand -hex 32)
export VELLUM_LOCAL_IDENTITIES
VELLUM_LOCAL_IDENTITIES=$(jq -cn --arg digest "$identity" \
  '{($digest): {kind: "human", subject: "00000000-0000-4000-8000-000000000001"}}')
api=$("${runtime[@]}" run -d --network host -v "$ca_mount" -e VELLUM_MODE -e DATABASE_URL -e VELLUM_LISTEN \
  -e VELLUM_STUDIO_DIST -e VELLUM_BLOB_URL -e VELLUM_QUEUE_URL -e VELLUM_LOCAL_IDENTITIES "$image" api)
base="http://$VELLUM_LISTEN"
status=$(curl -fsS --retry 4 --retry-delay 1 --retry-connrefused --max-time 5 -o /dev/null -w '%{http_code}' "$base/healthz") ||
  { "${runtime[@]}" logs "$api" >&2; exit 1; }
[[ $status == 204 ]]
if "${runtime[@]}" run --rm --network none -e VELLUM_MODE=azure \
    -e VELLUM_EXPECTED_DATABASE_HOST=restore.postgres.database.azure.com \
    -e DATABASE_URL=postgresql://fixture@source.postgres.database.azure.com/vellum \
    "$image" migrate >"$temp/reject" 2>&1; then
  printf 'The image accepted a wrong Azure database host.\n' >&2
  exit 1
fi
grep -q 'does not match the approved Vellum database endpoint' "$temp/reject"
curl -fsS --max-time 5 "$base/" -o "$temp/index.html"
[[ $(curl -sS --max-time 5 -o /dev/null -w '%{http_code}' "$base/v1/browser-identity") == 404 ]]
for asset in browser.mjs session.mjs redirect.html vendor/msal-browser/index.mjs \
  vendor/msal-browser/redirect_bridge/index.mjs vendor/msal-common/index-browser.mjs \
  vendor/msal-browser/LICENSE vendor/msal-common/LICENSE; do
  curl -fsS --max-time 5 -D "$temp/headers" "$base/enterprise-auth/$asset" -o "$temp/asset"
  test -s "$temp/asset"
  case "$asset" in
    *.mjs) grep -Eqi '^content-type: (text|application)/javascript' "$temp/headers" ;;
    *.html) grep -qi '^content-type: text/html' "$temp/headers" ;;
  esac
done
curl -fsS --max-time 5 "$base/THIRD-PARTY-NOTICES/msal.json" | jq -e . >/dev/null
curl -fsS --max-time 5 "$base/THIRD-PARTY-NOTICES/Carlito-OFL.txt" |
  cmp - "$(dirname "$0")/../crates/formats/assets/carlito/OFL.txt"
mapfile -t modules < <(grep -oE '"[a-zA-Z0-9_./-]+\.wasm"' "$temp/index.html" | tr -d '"' | sort -u)
[[ ${#modules[@]} == 1 ]]
curl -fsS --max-time 5 -D "$temp/headers" "$base/${modules[0]}" -o "$temp/studio.wasm"
grep -qi '^content-type: application/wasm' "$temp/headers"
python3 - "$temp/studio.wasm" <<'PY'
from pathlib import Path
from sys import argv
with Path(argv[1]).open("rb") as wasm:
    assert wasm.read(4) == b"\x00asm"
PY
printf 'Migrated PostgreSQL over verified TLS and served /healthz and the built WASM from the API origin.\n'

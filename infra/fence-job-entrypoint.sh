#!/usr/bin/env bash
set -euo pipefail

# Debian bookworm's libpq needs an explicit CA file, rather than sslrootcert=system.
export PGSSLROOTCERT=/etc/ssl/certs/ca-certificates.crt
if [[ ${DB_AUTH:?} == managed-identity ]]; then
  PGPASSWORD=$(
    curl -fsS --max-time 10 --get "${IDENTITY_ENDPOINT:?}" \
      -H "X-IDENTITY-HEADER: ${IDENTITY_HEADER:?}" \
      --data-urlencode api-version=2019-08-01 \
      --data-urlencode "client_id=${AZURE_CLIENT_ID:?}" \
      --data-urlencode resource=https://ossrdbms-aad.database.windows.net |
      jq -er '.access_token | strings | select(length > 0)'
  )
  export PGPASSWORD
fi

case "${1:?}" in
  drain)
    : "${EXPECTED_EPOCH:?}" "${CLAIM_EPOCH:?}"
    status=$(bash /app/print-fence.sh status)
    if jq -e --arg epoch "$CLAIM_EPOCH" '.epoch == $epoch and .enabled == false' <<< "$status" >/dev/null; then
      bash /app/print-fence.sh check "$CLAIM_EPOCH"
    else
      bash /app/print-fence.sh close "$EXPECTED_EPOCH"
      bash /app/print-fence.sh rotate "$EXPECTED_EPOCH" "$CLAIM_EPOCH"
    fi
    ;;
  close) bash /app/print-fence.sh close "${EXPECTED_EPOCH:?}" ;;
  begin-restore) bash /app/print-fence.sh begin-restore "${EXPECTED_EPOCH:?}" "${CLAIM_EPOCH:?}" ;;
  open) bash /app/print-fence.sh open "${CLAIM_EPOCH:?}" ;;
  check-restore) bash /app/print-fence.sh check-restore "${CLAIM_EPOCH:?}" ;;
  open-restore) bash /app/print-fence.sh open-restore "${CLAIM_EPOCH:?}" ;;
  status) bash /app/print-fence.sh status ;;
  *) exit 2 ;;
esac

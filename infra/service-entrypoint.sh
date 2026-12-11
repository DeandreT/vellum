#!/usr/bin/env bash
set -euo pipefail

recovery=false
if [[ ${VELLUM_MODE:-} == azure ]]; then
  if [[ ${1:-} == recover-job ]]; then
    recovery=true
    trap 'if (( $? == 0 )); then
      printf "%s\n" '\''{"fields":{"event":"restore_operation","outcome":"completed"}}'\''
    else
      printf "%s\n" '\''{"fields":{"event":"restore_operation","outcome":"failed"}}'\'' >&2
    fi' EXIT
  fi
  # The private endpoint is selected by ARM. A copied Key Vault secret must not
  # silently attach an isolated recovery job or workload to its source server.
  invalid_dsn() {
    printf 'The Azure database URL does not match the approved Vellum database endpoint.\n' >&2
    exit 1
  }
  expected=${VELLUM_EXPECTED_DATABASE_HOST:-}
  [[ $expected =~ ^[a-z0-9-]+\.postgres\.database\.azure\.com$ ]] || invalid_dsn
  case "${DATABASE_URL:-}" in
    postgres://*|postgresql://*) ;;
    *) invalid_dsn ;;
  esac
  endpoint=${DATABASE_URL#*://}
  authority=${endpoint%%/*}
  host=${authority#*@}
  database=${endpoint#*/}
  [[ $authority == *@* && $authority != *\?* && $endpoint != *\#* &&
    ( $host == "$expected" || $host == "$expected:5432" ) &&
    ${database%%\?*} == vellum ]] || invalid_dsn
  if [[ $database == *\?* ]]; then
    IFS='&' read -r -a options <<< "${database#*\?}"
    for option in "${options[@]}"; do
      case "$option" in
        sslmode=verify-full|sslrootcert=*|application_name=*) ;;
        *) invalid_dsn ;;
      esac
    done
  fi
fi

if [[ $recovery == true ]]; then
  /usr/local/bin/vellum-service "$@" >/dev/null 2>&1
else
  exec /usr/local/bin/vellum-service "$@"
fi

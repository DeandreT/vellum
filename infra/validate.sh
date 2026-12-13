#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
temp=$(mktemp -d)
trap 'rm -r -- "$temp"' EXIT

for template in infra/*.bicep; do
  # Fail on warnings as well as compiler errors; the whole module graph is included.
  if ! lint=$(bicep lint "$template" 2>&1) || [[ -n $lint ]]; then
    printf '%s\n' "$lint" >&2
    exit 1
  fi
  bicep build "$template" --outfile "$temp/$(basename "${template%.bicep}").json"
done
python3 infra/test-contract.py "$temp"
python3 infra/test-monitor.py "$temp"

actionlint .github/workflows/azure-*.yml
for script in infra/*.sh; do bash -n "$script"; done
if command -v shellcheck >/dev/null; then shellcheck -x infra/*.sh; fi
expect_db_rejection() {
  if VELLUM_MODE=azure VELLUM_EXPECTED_DATABASE_HOST=isolated.postgres.database.azure.com \
      DATABASE_URL="$1" bash infra/service-entrypoint.sh migrate >"$temp/guard" 2>&1; then
    return 1
  fi
  grep -q 'does not match the approved Vellum database endpoint' "$temp/guard"
}
expect_db_rejection 'postgresql://fixture@source.postgres.database.azure.com/vellum'
expect_db_rejection 'postgresql://fixture@source.postgres.database.azure.com?application_name=@isolated.postgres.database.azure.com/vellum'
expect_db_rejection 'postgresql://fixture@isolated.postgres.database.azure.com/vellum?%68ost=source.postgres.database.azure.com'
for action in prepare-restore hold-restored-job recover-job; do
  if VELLUM_MODE=azure VELLUM_EXPECTED_DATABASE_HOST=isolated.postgres.database.azure.com \
      DATABASE_URL='postgresql://ignored-secret@source.postgres.database.azure.com/vellum' \
      bash infra/service-entrypoint.sh "$action" >"$temp/result" 2>"$temp/error"; then
    exit 1
  fi
  jq -e '.fields == {event:"restore_operation",outcome:"failed"}' "$temp/result" >/dev/null
  if grep -q ignored-secret "$temp/error"; then exit 1; fi
done
bash infra/test-teardown.sh
bash infra/test-stage-gate.sh
bash infra/test-monitor-operations.sh
bash infra/test-restore-activation.sh
bash infra/test-print-fence.sh "${1:-}"

#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=infra/azure-target.sh
source "$(dirname -- "${BASH_SOURCE[0]}")/azure-target.sh"

require_live_target
: "${SOURCE_STORAGE:?Set the authorized backup/source storage account}"
: "${PGUSER:?Use the private restore verifier principal}"
[[ $SOURCE_STORAGE =~ ^[a-z0-9]{3,24}$ ]]
PGHOST=$(foundation_output postgresHost)
[[ $PGHOST =~ ^[a-z0-9-]+\.postgres\.database\.azure\.com$ ]] || fail 'The isolated restored server is not configured.'
export PGHOST PGDATABASE=vellum PGSSLMODE=verify-full PGCONNECT_TIMEOUT=10
export PGSSLROOTCERT="${PGSSLROOTCERT:-system}"
[[ $(az group show -n "$GROUP" --only-show-errors --query tags.recoveryOnly -o tsv) == true ]] ||
  fail 'Recovery requires a dedicated isolation group.'
[[ $(az containerapp list -g "$GROUP" --only-show-errors --query 'length(@)' -o tsv) == 0 ]] ||
  fail 'Recovery validation requires an app-free destination.'
blob_url=$(foundation_output blobUrl)
[[ $blob_url =~ ^https://([a-z0-9]{3,24})\.blob\.core\.windows\.net/artifacts$ ]] ||
  fail 'Invalid foundation Blob endpoint.'
target=${BASH_REMATCH[1]}
[[ $target != "$SOURCE_STORAGE" ]] || fail 'Source and destination storage must differ.'

temp=$(mktemp -d)
trap 'rm -r -- "$temp"' EXIT
psql -XqAt --no-password -v ON_ERROR_STOP=1 <<'SQL' > "$temp/manifest"
SELECT tenant_id || '-revision-' || sha256 FROM public.revisions
UNION
SELECT tenant_id || '-payload-' || content_sha256 FROM public.jobs
ORDER BY 1;
SQL

# Recovery order: verify the downloaded backup, never overwrite a target, verify the target bytes.
# A soft-deleted source can be restored from its authorized version before rerunning this step.
storage=(az storage blob)
flags=(--auth-mode login --container-name artifacts --only-show-errors)
while IFS= read -r name; do
  [[ $name =~ ^[a-f0-9-]{36}-(revision|payload)-([a-f0-9]{64})$ ]] || fail 'Invalid Blob reference in restored DB.'
  digest=${BASH_REMATCH[2]}
  exists=$("${storage[@]}" exists "${flags[@]}" --account-name "$target" -n "$name" --query exists -o tsv)
  if [[ $exists == false ]]; then
    "${storage[@]}" download "${flags[@]}" --account-name "$SOURCE_STORAGE" -n "$name" \
      --file "$temp/blob" --no-progress -o none
    printf '%s  %s\n' "$digest" "$temp/blob" | sha256sum --check --status ||
      fail 'A backup Blob does not match its database digest.'
    "${storage[@]}" upload "${flags[@]}" --account-name "$target" -n "$name" \
      --file "$temp/blob" --overwrite false --no-progress -o none
    rm -- "$temp/blob"
  fi
  "${storage[@]}" download "${flags[@]}" --account-name "$target" -n "$name" \
    --file "$temp/blob" --no-progress -o none
  printf '%s  %s\n' "$digest" "$temp/blob" | sha256sum --check --status ||
    fail 'A restored Blob does not match its database digest.'
  rm -- "$temp/blob"
done < "$temp/manifest"

jq -n --arg instance "$INSTANCE" --arg host "$PGHOST" \
  --arg sha "$(sha256sum < "$temp/manifest" | cut -d ' ' -f1)" \
  --argjson objects "$(wc -l < "$temp/manifest")" \
  '{instance: $instance, restoredHost: $host, referencesSha256: $sha, verifiedObjects: $objects}'

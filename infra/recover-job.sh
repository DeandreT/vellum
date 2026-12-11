#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=infra/azure-target.sh
source "$(dirname -- "${BASH_SOURCE[0]}")/azure-target.sh"
cd -- "$(dirname -- "${BASH_SOURCE[0]}")"

require_live_target
: "${JOB_ID:?}" "${CLOSED_EPOCH:?}" "${PAYLOAD_DIGEST:?}" "${OPERATOR_ID:?}" "${JOURNAL_REF:?}" "${DB_SECRET_VERSION:?}"
: "${RESTORE_SOURCE_EPOCH:?Record the fenced source epoch in the protected recovery environment}"
[[ $JOB_ID =~ $uuid && $CLOSED_EPOCH =~ $uuid && $OPERATOR_ID =~ $uuid &&
  $RESTORE_SOURCE_EPOCH =~ $uuid && $CLOSED_EPOCH != "$RESTORE_SOURCE_EPOCH" && $CLOSED_EPOCH != "$nil" &&
  $PAYLOAD_DIGEST =~ ^[a-f0-9]{64}$ && $DB_SECRET_VERSION =~ ^[a-f0-9]{32}$ &&
  $JOURNAL_REF =~ ^[A-Za-z0-9][A-Za-z0-9._:/-]{0,127}$ ]] || fail 'Invalid explicit recovery arguments.'
[[ $(foundation_output postgresMode) == recovered &&
  $(az group show -n "$GROUP" --only-show-errors --query tags.recoveryOnly -o tsv) == true &&
  $(az containerapp list -g "$GROUP" --only-show-errors --query 'length(@)' -o tsv) == 0 ]] ||
  fail 'Explicit recovery is allowed only in an app-free, isolated restored foundation.'
verify_artifact
postgres_host=$(foundation_output postgresHost)
[[ $postgres_host =~ ^[a-z0-9-]+\.postgres\.database\.azure\.com$ ]] || fail 'Invalid restored database hostname.'

tags=$(jq -cn --arg stage "$STAGE" --arg owner "$OWNER" --arg id "$INSTANCE" --arg expires "$EXPIRES" \
  '{project:"vellum", stage:$stage, owner:$owner, instanceId:$id, expiresOn:$expires}')
db_auth=managed-identity
[[ $STAGE != sandbox ]] || db_auth=''
az deployment group create -g "$GROUP" -n "vellum-recovery-${GITHUB_RUN_ID:?}-${GITHUB_RUN_ATTEMPT:?}" \
  --template-file recovery.bicep --mode Incremental --only-show-errors -o none \
  --parameters "name=$VELLUM_NAME" "location=$REGION" "tags=$tags" "registryServer=$SERVER" \
  "image=$IMAGE" "dbSecretVersion=$DB_SECRET_VERSION" "dbAuth=$db_auth" "postgresHost=$postgres_host" \
  "blobUrl=$(foundation_output blobUrl)" "queueUrl=$(foundation_output queueUrl)"
override=$(mktemp)
trap 'rm -f -- "$override"' EXIT
az containerapp job show -g "$GROUP" -n "$VELLUM_NAME-recovery" \
  --query properties.template --only-show-errors -o json |
  jq -e --arg image "$IMAGE" --arg job "$JOB_ID" --arg epoch "$CLOSED_EPOCH" \
    --arg digest "$PAYLOAD_DIGEST" --arg operator "$OPERATOR_ID" --arg journal "$JOURNAL_REF" '
    select(.containers | length == 1 and .[0].name == "recovery" and .[0].image == $image and
      .[0].args == ["recover-job"]) |
    .containers[0].args += [$job, $epoch, $digest, $operator, $journal]
  ' > "$override" || fail 'Recovery job template does not match the signed service digest.'
run_job "$VELLUM_NAME-recovery" 180 --yaml "$override"

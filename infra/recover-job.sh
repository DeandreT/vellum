#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=infra/azure-target.sh
source "$(dirname -- "${BASH_SOURCE[0]}")/azure-target.sh"
cd -- "$(dirname -- "${BASH_SOURCE[0]}")"

require_live_target
operation=${RECOVERY_OPERATION:?Set prepare-restore, hold-restored-job or recover-job}
: "${CLOSED_EPOCH:?}" "${OPERATOR_ID:?}" "${JOURNAL_REF:?}" "${DB_SECRET_VERSION:?}"
: "${RESTORE_SOURCE_EPOCH:?Record the fenced source epoch in the protected recovery environment}"
[[ $CLOSED_EPOCH =~ $uuid && $OPERATOR_ID =~ $uuid && $OPERATOR_ID != "$nil" &&
  $RESTORE_SOURCE_EPOCH =~ $uuid && $CLOSED_EPOCH != "$RESTORE_SOURCE_EPOCH" && $CLOSED_EPOCH != "$nil" &&
  $DB_SECRET_VERSION =~ ^[a-f0-9]{32}$ &&
  $JOURNAL_REF =~ ^[A-Za-z0-9][A-Za-z0-9._:/-]{0,127}$ ]] || fail 'Invalid explicit recovery arguments.'
case "$operation" in
  prepare-restore)
    args=("$operation" "$CLOSED_EPOCH" "$OPERATOR_ID" "$JOURNAL_REF")
    ;;
  hold-restored-job)
    [[ ${JOB_ID:-} =~ $uuid ]] || fail 'Specify the exact job to hold.'
    args=("$operation" "$JOB_ID" "$CLOSED_EPOCH" "$OPERATOR_ID" "$JOURNAL_REF")
    ;;
  recover-job)
    [[ ${JOB_ID:-} =~ $uuid && ${PAYLOAD_DIGEST:-} =~ ^[a-f0-9]{64}$ ]] || fail 'Specify the job and verified payload digest.'
    args=("$operation" "$JOB_ID" "$CLOSED_EPOCH" "$PAYLOAD_DIGEST" "$OPERATOR_ID" "$JOURNAL_REF")
    ;;
  *) fail 'Unknown restore operation.' ;;
esac
[[ $(foundation_output postgresMode) == recovered &&
  $(az group show -n "$GROUP" --only-show-errors --query tags.recoveryOnly -o tsv) == true &&
  $(az containerapp list -g "$GROUP" --only-show-errors --query 'length(@)' -o tsv) == 0 ]] ||
  fail 'Explicit recovery is allowed only in an app-free, isolated restored foundation.'
postgres_host=$(foundation_output postgresHost)
[[ $postgres_host =~ ^[a-z0-9-]+\.postgres\.database\.azure\.com$ ]] || fail 'Invalid restored database hostname.'
if [[ $operation == recover-job ]]; then
  jq -se --arg instance "$INSTANCE" --arg host "$postgres_host" \
    --arg source "$RESTORE_SOURCE_EPOCH" --arg epoch "$CLOSED_EPOCH" \
    --arg job "$JOB_ID" --arg digest "$PAYLOAD_DIGEST" --arg ref "$JOURNAL_REF" '
    length == 1 and (.[0] |
      .approved == true and .disposition == "reviewed_no_handoff_candidate" and
      .instance == $instance and .restoredHost == $host and .sourceEpoch == $source and .closedEpoch == $epoch and
      .job == $job and .payloadSha256 == $digest and .journalRef == $ref and
      ($ref | test("^preflight/[a-f0-9]{64}$")))
  ' <<< "${RECOVERY_JOB_APPROVAL:-null}" >/dev/null ||
    fail 'Recovering a job requires matching independently reviewed restore preflight evidence.'
fi
verify_artifact vellum-service "${IMAGE_DIGEST:-}"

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
  jq -e --arg image "$IMAGE" --argjson args "$(jq -cn --args '$ARGS.positional' "${args[@]}")" '
    select(.containers | length == 1 and .[0].name == "recovery" and .[0].image == $image and
      .[0].args == ["recover-job"]) |
    .containers[0].args = $args
  ' > "$override" || fail 'Recovery job template does not match the signed service digest.'
run_job "$VELLUM_NAME-recovery" 180 --yaml "$override"

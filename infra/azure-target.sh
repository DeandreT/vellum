#!/usr/bin/env bash
# Source after OIDC login. All mutable operations share this custody check.
set -euo pipefail

fail() { printf '%s\n' "$*" >&2; exit 1; }
uuid='^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$'
# shellcheck disable=SC2034  # Shared with the deployment and fence entry points.
nil=00000000-0000-0000-0000-000000000000

require_target() {
  : "${GROUP:?}" "${VELLUM_NAME:?}" "${STAGE:?}" "${REGION:?}" "${INSTANCE:?}"
  : "${AZURE_SUBSCRIPTION_ID:?}" "${AZURE_TENANT_ID:?}"
  [[ $VELLUM_NAME =~ ^[a-z][a-z0-9]{2,11}$ && $INSTANCE =~ $uuid && $STAGE =~ ^(registry|sandbox|staging|production)$ ]] ||
    fail 'Invalid protected Vellum target.'
  local account group
  account=$(az account show --only-show-errors -o json)
  jq -e --arg sub "$AZURE_SUBSCRIPTION_ID" --arg tenant "$AZURE_TENANT_ID" \
    '.id == $sub and .tenantId == $tenant' <<< "$account" >/dev/null ||
    fail 'OIDC account differs from the approved subscription/tenant.'
  group=$(az group show -n "$GROUP" --only-show-errors -o json)
  jq -e --arg region "$REGION" --arg instance "$INSTANCE" --arg stage "$STAGE" '
    .location == $region and .tags.project == "vellum" and .tags.stage == $stage and
    .tags.instanceId == $instance and (.tags.owner | strings | length > 0)
  ' <<< "$group" >/dev/null || fail 'Resource-group custody tags or region do not match.'
  # shellcheck disable=SC2034  # Applied as a tag by callers that deploy ARM templates.
  OWNER=$(jq -er '.tags.owner' <<< "$group")
  EXPIRES=$(jq -er '.tags.expiresOn' <<< "$group")
  [[ $EXPIRES =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z$ ]] ||
    fail 'Resource group needs an ISO 8601 UTC expiry.'
}

require_live_target() {
  require_target
  (( $(date -u -d "$EXPIRES" +%s) > $(date +%s) )) || fail 'Resource-group TTL has expired.'
}

foundation_output() {
  az deployment group show -g "$GROUP" -n vellum-foundation --only-show-errors \
    --query "properties.outputs.$1.value" -o tsv
}

monitor_environment_id() {
  printf '/subscriptions/%s/resourceGroups/%s/providers/Microsoft.App/managedEnvironments/%s-apps\n' \
    "$AZURE_SUBSCRIPTION_ID" "$GROUP" "$VELLUM_NAME"
}

environment_diagnostics() {
  local id
  id=$(monitor_environment_id)
  az rest --method get --url "$id/providers/Microsoft.Insights/diagnosticSettings?api-version=2021-05-01-preview" \
    --only-show-errors -o json |
    jq -ce 'select(.nextLink == null) | .value | arrays | select(all(.[]; .name | type == "string"))'
}

# Stored on the API by the deployment job that follows the successful
# restore-only fence operation. Keep it scoped to this database and custody ID.
restore_activation_epoch() {
  jq -r --arg app "$VELLUM_NAME-api" --arg host "$1" --arg instance "$INSTANCE" --arg uuid "$uuid" '
    .[] | select(.name == $app and .tags.instanceId == $instance and .tags.restoredDatabaseHost == $host)
    | .tags.restoreActivationEpoch | strings | select(test($uuid))
  '
}

registry_target() {
  local deployment=vellum-foundation
  [[ $STAGE != registry ]] || deployment=vellum-registry
  local outputs
  outputs=$(az deployment group show -g "$GROUP" -n "$deployment" --only-show-errors \
    --query properties.outputs -o json)
  REGISTRY=$(jq -er '.registryName.value' <<< "$outputs")
  SERVER=$(jq -er '.registryServer.value' <<< "$outputs")
  REGISTRY_SUB=$(jq -er '.registrySubscription.value' <<< "$outputs")
  [[ $REGISTRY =~ ^[a-z0-9]{5,50}$ && $SERVER == "$REGISTRY.azurecr.io" && $REGISTRY_SUB =~ $uuid ]] ||
    fail 'The tagged deployment did not publish the expected ACR.'
}

require_artifact() {
  [[ ${IMAGE_DIGEST:-} =~ ^sha256:[a-f0-9]{64}$ && ${SOURCE_COMMIT:-} =~ ^[a-f0-9]{40}$ ]] ||
    fail 'Provide a sha256 OCI digest and a 40-character source commit.'
}

verify_artifact() {
  local repository=${1:-vellum-service} digest=${2:-${IMAGE_DIGEST:-}}
  [[ $repository =~ ^vellum-(service|operations)$ && $digest =~ ^sha256:[a-f0-9]{64}$ &&
    ${SOURCE_COMMIT:-} =~ ^[a-f0-9]{40}$ ]] ||
    fail 'Invalid release subject.'
  registry_target
  az acr login -n "$REGISTRY" --subscription "$REGISTRY_SUB" --only-show-errors -o none
  IMAGE="$SERVER/$repository@$digest"
  gh attestation verify "oci://$IMAGE" --repo "$GITHUB_REPOSITORY" \
    --signer-workflow "$GITHUB_REPOSITORY/.github/workflows/azure-image.yml" \
    --source-ref refs/heads/main --source-digest "$SOURCE_COMMIT" --deny-self-hosted-runners
  cosign verify --certificate-oidc-issuer https://token.actions.githubusercontent.com \
    --certificate-identity "https://github.com/$GITHUB_REPOSITORY/.github/workflows/azure-image.yml@refs/heads/main" \
    --certificate-github-workflow-sha "$SOURCE_COMMIT" \
    --certificate-github-workflow-ref refs/heads/main "$IMAGE" >/dev/null
}

# Stable is a separate signed subject, not an unverified residual weight.
verified_incumbent_image() {
  set -e
  local stable_image SOURCE_COMMIT IMAGE
  stable_image=$(az containerapp revision show -g "$GROUP" -n "$VELLUM_NAME-$1" \
    --revision "$2" --only-show-errors -o json |
    jq -er '.properties.template.containers | select(length == 1) | .[0].image') || exit 1
  SOURCE_COMMIT=${3:?Pin the incumbent source independently}
  verify_artifact vellum-service "${stable_image##*@}" >&2
  [[ $stable_image == "$IMAGE" ]] || fail 'Stable revision does not use the signed service image.'
  printf '%s\n' "$IMAGE"
}

run_job() {
  local job=$1 timeout=$2 execution id
  shift 2
  execution=$(az containerapp job start -g "$GROUP" -n "$job" --query name -o tsv --only-show-errors "$@")
  [[ $execution == "$job-"* ]] || fail 'Azure did not identify the exact job execution.'
  id="/subscriptions/$AZURE_SUBSCRIPTION_ID/resourceGroups/$GROUP/providers/Microsoft.App/jobs/$job/executions/$execution"
  az resource wait --ids "$id" --api-version 2025-01-01 --interval 10 --timeout "$timeout" \
    --custom "properties.status == 'Succeeded' || properties.status == 'Failed' || properties.status == 'Stopped'"
  [[ $(az resource show --ids "$id" --api-version 2025-01-01 --query properties.status -o tsv) == Succeeded ]] ||
    fail "Execution $execution did not succeed."
  printf 'Succeeded execution: %s\n' "$execution"
}

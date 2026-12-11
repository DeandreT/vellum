#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=infra/azure-target.sh
source "$(dirname -- "${BASH_SOURCE[0]}")/azure-target.sh"
cd -- "$(dirname -- "${BASH_SOURCE[0]}")"

command=${1:?Usage: deploy.sh what-if|bootstrap-schema|rollout}
require_live_target
verify_artifact
: "${ENTRA_AUDIENCE:?}" "${CLAIM_EPOCH:?}" "${DB_SECRET_VERSIONS:?}"
[[ $ENTRA_AUDIENCE =~ $uuid && $AZURE_TENANT_ID =~ $uuid && $CLAIM_EPOCH =~ $uuid && $CLAIM_EPOCH != "$nil" ]] ||
  fail 'Invalid audience, tenant or claim epoch.'
jq -e '
  keys == ["agent", "api", "migrate", "worker"] and
  all(.[]; type == "string" and test("^[a-f0-9]{32}$"))
' <<< "$DB_SECRET_VERSIONS" >/dev/null || fail 'Each database role requires a pinned Key Vault secret version.'

postgres_mode=$(foundation_output postgresMode)
postgres_host=$(foundation_output postgresHost)
[[ $postgres_mode == new || $postgres_mode == recovered ]] || fail 'The foundation has no active database.'
[[ $postgres_host =~ ^[a-z0-9-]+\.postgres\.database\.azure\.com$ ]] || fail 'Invalid foundation database hostname.'
if [[ $postgres_mode == recovered && $command != what-if ]]; then
  [[ $command == rollout ]] || fail 'Recovered databases must not be bootstrapped as empty.'
  jq -e --arg instance "$INSTANCE" --arg host "$postgres_host" \
    --arg closed "${EXPECTED_EPOCH:-}" --arg next "$CLAIM_EPOCH" --arg uuid "$uuid" '
    .instance == $instance and .restoredHost == $host and
    (.referencesSha256 | strings | test("^[a-f0-9]{64}$")) and
    (.sourceEpoch | strings | test($uuid)) and .sourceEpoch != $closed and .sourceEpoch != $next and
    .closedEpoch == $closed and ($closed | test($uuid)) and
    .journalsReconciled == true and .readinessReconciled == true and
    .sourceFenceClosed == true and .previousQueuesIsolated == true
  ' <<< "${RECOVERY_APPROVAL:?Protected restore attach evidence is required}" >/dev/null ||
    fail 'Recovery attach evidence does not match the isolated restore.'
fi

apps=$(az containerapp list -g "$GROUP" --only-show-errors -o json)
app_count=$(jq --arg name "$VELLUM_NAME" '[.[] | select(.name | IN($name+"-api",$name+"-agent",$name+"-worker"))] | length' <<< "$apps")
stable=${STABLE_API_REVISION:-}
if [[ $app_count == 0 ]]; then
  [[ -z $stable ]] || fail 'An empty target cannot have a stable API revision.'
else
  [[ $command != bootstrap-schema && $stable == "$VELLUM_NAME-api--"* ]] ||
    fail 'An upgrade requires the exact current stable API revision.'
  jq -e --arg app "$VELLUM_NAME-api" --arg rev "$stable" '
    any(.[]; .name == $app and
      [.properties.configuration.ingress.traffic[] | select(.weight > 0)] |
      length == 1 and .[0].revisionName == $rev and .[0].weight == 100)
  ' <<< "$apps" >/dev/null || fail 'Pin 100% HTTP traffic to the stable revision before deploying the next candidate.'
  # Routing and code promotion have an independent window from secret rotation.
  for role in api agent worker; do
    version=$(jq -r --arg role "$role" '.[$role]' <<< "$DB_SECRET_VERSIONS")
    jq -e --arg app "$VELLUM_NAME-$role" --arg ver "$version" '
      any(.[]; .name == $app and .tags.dbSecretVersion == $ver)
    ' <<< "$apps" >/dev/null || fail 'App credentials differ from the pinned deployment; rotate them in a separate maintenance window.'
  done
fi

params=(
  "name=$VELLUM_NAME" "location=$REGION" "stage=$STAGE" "instanceId=$INSTANCE"
  "owner=$OWNER" "expiresOn=$EXPIRES" "imageDigest=$IMAGE_DIGEST"
  "registryServer=$SERVER"
  "postgresHost=$postgres_host"
  "entraTenant=$AZURE_TENANT_ID" "entraAudience=$ENTRA_AUDIENCE"
  "claimEpoch=$CLAIM_EPOCH" "dbSecretVersions=$DB_SECRET_VERSIONS"
  "stableApiRevision=$stable" "apiCanaryPercent=0"
)

template() {
  local verb=$1 phase=$2
  shift 2
  az deployment group "$verb" --only-show-errors -g "$GROUP" --mode Incremental \
    -n "vellum-$phase-${GITHUB_RUN_ID:?}-${GITHUB_RUN_ATTEMPT:?}" \
    --template-file workloads.bicep --parameters "${params[@]}" "phase=$phase" "$@"
}

run_migration() {
  template create migration -o none
  run_job "$VELLUM_NAME-migrate" 720
}

check_workload_edges() {
  local name="$VELLUM_NAME" state
  state=$(az containerapp list -g "$GROUP" --only-show-errors -o json)
  jq -e --arg name "$name" '
    any(.[]; .name == $name+"-worker" and .properties.configuration.ingress == null and
      .properties.template.scale.minReplicas == 1) and
    any(.[]; .name == $name+"-agent" and .properties.configuration.ingress.clientCertificateMode == "require") and
    any(.[]; .name == $name+"-api" and .properties.configuration.ingress.external == true)
  ' <<< "$state" >/dev/null || fail 'Observed ACA ingress or worker minimum does not match the contract. Printing stays closed.'
}

case "$command" in
  what-if)
    template validate migration
    template what-if migration
    template validate application
    template what-if application
    ;;
  bootstrap-schema)
    [[ $app_count == 0 ]] || fail 'Bootstrap is only for an app-free target.'
    run_migration
    ;;
  rollout)
    [[ ${FENCED_INSTANCE:-} == "$INSTANCE" && ${FENCED_EPOCH:-} == "$CLAIM_EPOCH" ]] ||
      fail 'The independent database fence did not approve this target and epoch.'
    run_migration
    template create application -o none
    check_workload_edges
    printf 'Installed %s with printing closed at %s. Stable API revision: %s\n' "$IMAGE" "$CLAIM_EPOCH" "${stable:-first deployment}"
    ;;
  *) fail 'Unknown deployment phase.' ;;
esac

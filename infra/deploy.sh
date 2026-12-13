#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=infra/azure-target.sh
source "$(dirname -- "${BASH_SOURCE[0]}")/azure-target.sh"
# shellcheck source=infra/stage-gate.sh
source "$(dirname -- "${BASH_SOURCE[0]}")/stage-gate.sh"
cd -- "$(dirname -- "${BASH_SOURCE[0]}")"

command=${1:?Usage: deploy.sh what-if|bootstrap-schema|rollout|restore-ingress}
require_live_target
verify_artifact vellum-service "${IMAGE_DIGEST:-}"
[[ $command == what-if ]] || require_stage_approval deploy
: "${ENTRA_AUDIENCE:?}" "${CLAIM_EPOCH:?}" "${DB_SECRET_VERSIONS:?}"
[[ $ENTRA_AUDIENCE =~ $uuid && $AZURE_TENANT_ID =~ $uuid && $CLAIM_EPOCH =~ $uuid && $CLAIM_EPOCH != "$nil" ]] ||
  fail 'Invalid audience, tenant or claim epoch.'
if [[ $command != bootstrap-schema && -n ${ENTRA_SPA_CLIENT_ID:-} ]]; then
  [[ $ENTRA_SPA_CLIENT_ID =~ $uuid && $ENTRA_SPA_CLIENT_ID != "$nil" ]] ||
    fail 'Invalid Studio SPA client ID.'
fi
jq -e '
  keys == ["agent", "api", "migrate", "worker"] and
  all(.[]; type == "string" and test("^[a-f0-9]{32}$"))
' <<< "$DB_SECRET_VERSIONS" >/dev/null || fail 'Each database role requires a pinned Key Vault secret version.'

postgres_mode=$(foundation_output postgresMode)
postgres_host=$(foundation_output postgresHost)
[[ $postgres_mode == new || $postgres_mode == recovered ]] || fail 'The foundation has no active database.'
[[ $postgres_host =~ ^[a-z0-9-]+\.postgres\.database\.azure\.com$ ]] || fail 'Invalid foundation database hostname.'
apps=$(az containerapp list -g "$GROUP" --only-show-errors -o json)
activation_epoch=''
initial_restore=false
if [[ $postgres_mode == recovered ]]; then
  activation_epoch=$(restore_activation_epoch "$postgres_host" <<< "$apps")
  [[ -n $activation_epoch ]] || initial_restore=true
fi
if [[ $command == restore-ingress || ( $initial_restore == true && $command != what-if ) ]]; then
  [[ $command == rollout || $command == restore-ingress ]] || fail 'Recovered databases must not be bootstrapped as empty.'
  jq -e --arg instance "$INSTANCE" --arg host "$postgres_host" \
    --arg closed "${EXPECTED_EPOCH:-}" --arg next "$CLAIM_EPOCH" --arg uuid "$uuid" '
    .instance == $instance and .restoredHost == $host and
    (.referencesSha256 | strings | test("^[a-f0-9]{64}$")) and
    (.sourceEpoch | strings | test($uuid)) and .sourceEpoch != $closed and
    .closedEpoch == $closed and $next == $closed and ($closed | test($uuid)) and
    (.journalsReconciled == true or .unavailableJournalsHeld == true) and .readinessReconciled == true and
    .sourceFenceClosed == true and .previousQueuesIsolated == true
  ' <<< "${RECOVERY_APPROVAL:?Protected restore attach evidence is required}" >/dev/null ||
    fail 'Recovery attach evidence does not match the isolated restore.'
fi

public_ingress=true
[[ $initial_restore == false || $command == restore-ingress ]] || public_ingress=false
if [[ $command == restore-ingress ]]; then
  [[ $postgres_mode == recovered && ${RESTORE_OPEN_INSTANCE:-} == "$INSTANCE" &&
    ${RESTORE_OPEN_EPOCH:-} == "$CLAIM_EPOCH" &&
    ( -z $activation_epoch || $activation_epoch == "$CLAIM_EPOCH" ) ]] ||
    fail 'External restore ingress requires the matching recovered print release from this workflow run.'
  activation_epoch=$CLAIM_EPOCH
fi

app_count=$(jq --arg name "$VELLUM_NAME" '[.[] | select(.name | IN($name+"-api",$name+"-agent",$name+"-worker"))] | length' <<< "$apps")
stable=${STABLE_API_REVISION:-}
if [[ $command == restore-ingress ]]; then
  stable=$(jq -er --arg app "$VELLUM_NAME-api" --arg image "$IMAGE" '
    .[] | select(.name == $app and any(.properties.template.containers[]; .image == $image)) |
    .properties.latestReadyRevisionName | strings | select(length > 0)
  ' <<< "$apps") || fail 'The verified API candidate is no longer ready.'
fi
if [[ $app_count == 0 ]]; then
  [[ -z $stable ]] || fail 'An empty target cannot have a stable API revision.'
else
  [[ $command != bootstrap-schema && $stable == "$VELLUM_NAME-api--"* ]] ||
    fail 'An upgrade requires the exact current stable API revision.'
  jq -e --arg app "$VELLUM_NAME-api" --arg rev "$stable" '
    any(.[]; .name == $app and
      ([.properties.configuration.ingress.traffic[] | select(.weight > 0)] |
       length == 1 and .[0].revisionName == $rev and .[0].weight == 100))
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
  "publicIngress=$public_ingress"
  "restoreActivationEpoch=$activation_epoch"
  "entraTenant=$AZURE_TENANT_ID" "entraAudience=$ENTRA_AUDIENCE"
  "claimEpoch=$CLAIM_EPOCH" "dbSecretVersions=$DB_SECRET_VERSIONS"
  "stableApiRevision=$stable" "apiCanaryPercent=0"
)

template() {
  local verb=$1 phase=$2
  shift 2
  if [[ $phase == application && -n ${ENTRA_SPA_CLIENT_ID:-} ]]; then
    set -- "entraSpaClientId=$ENTRA_SPA_CLIENT_ID" "$@"
  fi
  az deployment group "$verb" --only-show-errors -g "$GROUP" --mode Incremental \
    -n "vellum-$phase-${GITHUB_RUN_ID:?}-${GITHUB_RUN_ATTEMPT:?}" \
    --template-file workloads.bicep --parameters "${params[@]}" "phase=$phase" "$@"
}

run_migration() {
  template create migration -o none
  run_job "$VELLUM_NAME-migrate" 720
}

incumbent=''
admit_roles() {
  timeout 32m python3 role-admission.py "$command" "$postgres_host" "$(foundation_output vaultUri)" "$IMAGE" "$stable" "$incumbent"
}

check_workload_edges() {
  local name="$VELLUM_NAME" state
  state=$(az containerapp list -g "$GROUP" --only-show-errors -o json)
  jq -e --arg name "$name" --argjson external "$public_ingress" '
    any(.[]; .name == $name+"-worker" and .properties.configuration.ingress == null and
      .properties.template.scale.minReplicas == 1) and
    any(.[]; .name == $name+"-agent" and .properties.configuration.ingress.clientCertificateMode == "require" and
      .properties.configuration.ingress.external == $external) and
    any(.[]; .name == $name+"-api" and .properties.configuration.ingress.external == $external)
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
    # Live overlap is only for an already identical history (no pending up).
    # A schema transition instead needs an isolated, app-free target.
    if (( app_count )); then
      incumbent='{}'
      for role in api agent worker; do
        if [[ $role == api ]]; then
          revision=$stable
          source_pin=${STABLE_SOURCE_COMMIT:?}
        else
          revision=$(jq -er --arg app "$VELLUM_NAME-$role" '
            [.[] | select(.name == $app)] | select(length == 1) |
            .[0].properties.latestReadyRevisionName | strings | select(length > 0)' <<< "$apps")
          source_pin=$(jq -er --arg role "$role" '.[$role] | strings' <<< "${INCUMBENT_SOURCES:?}")
        fi
        signed=$(verified_incumbent_image "$role" "$revision" "$source_pin")
        incumbent=$(jq -c --arg role "$role" --arg revision "$revision" --arg image "$signed" \
          --arg source "$source_pin" '.[$role]={$revision,$image,$source}' <<< "$incumbent")
      done
      admit_roles
    fi
    run_migration
    admit_roles
    template create application -o none
    check_workload_edges
    printf 'Installed %s with printing closed at %s. Stable API revision: %s\n' "$IMAGE" "$CLAIM_EPOCH" "${stable:-first deployment}"
    ;;
  restore-ingress)
    admit_roles
    template create application -o none
    check_workload_edges
    ;;
  *) fail 'Unknown deployment phase.' ;;
esac

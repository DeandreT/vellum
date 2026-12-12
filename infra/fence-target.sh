#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=infra/azure-target.sh
source "$(dirname -- "${BASH_SOURCE[0]}")/azure-target.sh"
# shellcheck source=infra/stage-gate.sh
source "$(dirname -- "${BASH_SOURCE[0]}")/stage-gate.sh"
cd -- "$(dirname -- "${BASH_SOURCE[0]}")"

operation=${1:?Usage: fence-target.sh close|begin-restore|drain|open}
if [[ $operation == close ]]; then require_target; else require_live_target; fi
postgres_mode=$(foundation_output postgresMode)
: "${PGUSER:?Use the DB print-fence principal, not an application role}"
PGHOST=$(foundation_output postgresHost)
[[ $PGHOST =~ ^[a-z0-9-]+\.postgres\.database\.azure\.com$ ]] || fail 'Invalid foundation database hostname.'
if [[ -n ${FENCE_SANDBOX_SECRET:-} ]]; then
  [[ $STAGE == sandbox && $FENCE_SANDBOX_SECRET =~ ^[a-f0-9]{32}$ ]] ||
    fail 'A database fence password is only supported in a disposable sandbox.'
fi
verify_artifact vellum-operations "${FENCE_IMAGE_DIGEST:?}"

activation_epoch=''
initial_restore=false
if [[ $postgres_mode == recovered && ( $operation == drain || $operation == open ) ]]; then
  activation_epoch=$(az containerapp list -g "$GROUP" --only-show-errors -o json | restore_activation_epoch "$PGHOST")
  [[ -n $activation_epoch ]] || initial_restore=true
fi

record_fence=false
case "$operation" in
  close) [[ ${EXPECTED_EPOCH:-} =~ $uuid ]] || fail 'Provide the expected current epoch.' ;;
  begin-restore)
    : "${RESTORE_SOURCE_EPOCH:?Record the fenced source epoch in the protected fence environment}"
    [[ $postgres_mode == recovered &&
      $(az group show -n "$GROUP" --only-show-errors --query tags.recoveryOnly -o tsv) == true &&
      $(az containerapp list -g "$GROUP" --only-show-errors --query 'length(@)' -o tsv) == 0 ]] ||
      fail 'Begin restore only in an app-free isolated database target.'
    [[ ${EXPECTED_EPOCH:-} =~ $uuid && ${CLAIM_EPOCH:-} =~ $uuid && $RESTORE_SOURCE_EPOCH =~ $uuid &&
      $CLAIM_EPOCH != "$nil" && $CLAIM_EPOCH != "$EXPECTED_EPOCH" && $CLAIM_EPOCH != "$RESTORE_SOURCE_EPOCH" ]] ||
      fail 'Select a fresh target-only restore epoch.'
    ;;
  drain)
    : "${EXPECTED_EPOCH:?}" "${CLAIM_EPOCH:?}"
    [[ $EXPECTED_EPOCH =~ $uuid && $CLAIM_EPOCH =~ $uuid && $CLAIM_EPOCH != "$nil" ]] ||
      fail 'Invalid rollout epochs.'
    if [[ $initial_restore == true ]]; then
      [[ $EXPECTED_EPOCH == "$CLAIM_EPOCH" ]] || fail 'Use the same prepared restore epoch through first rollout.'
      operation=check-restore
    else
      [[ $EXPECTED_EPOCH != "$CLAIM_EPOCH" ]] || fail 'Specify a fresh epoch for a normal rollout.'
    fi
    record_fence=true
    require_stage_approval deploy
    ;;
  open)
    : "${CLAIM_EPOCH:?}" "${IMAGE_DIGEST:?}"
    require_artifact
    require_stage_approval release
    [[ $CLAIM_EPOCH =~ $uuid && $CLAIM_EPOCH != "$nil" ]]
    if [[ $STAGE == production ]]; then
      python3 cohort-gate.py || fail 'Production cohort evidence is incomplete or outside the approved scope.'
    fi
    recovery=false
    if [[ $initial_restore == true ]] ||
      { [[ $activation_epoch == "$CLAIM_EPOCH" ]] && jq -e '.recovery == true' <<< "${PRINT_APPROVAL:-}" >/dev/null; }; then
      recovery=true
      operation=open-restore
    fi
    jq -e --arg instance "$INSTANCE" --arg epoch "$CLAIM_EPOCH" --argjson recovery "$recovery" \
      --arg source "$SOURCE_COMMIT" --arg image "$IMAGE_DIGEST" --arg ops "$FENCE_IMAGE_DIGEST" '
      .instance == $instance and .epoch == $epoch and .source == $source and
      .image == $image and .operations == $ops and
      (.evidence | strings | startswith("https://")) and
      .recovery == $recovery and
      (if $recovery then .restoredBlobsVerified == true and
        (.journalsReconciled == true or .unavailableJournalsHeld == true)
       else .journalsReconciled == true end)
    ' <<< "${PRINT_APPROVAL:?Protected print release evidence is required}" >/dev/null ||
      fail 'Print release evidence is missing or does not bind this instance, epoch and artifact.'
    verify_artifact vellum-service "${IMAGE_DIGEST:-}"
    expected_image="$SERVER/vellum-service@$IMAGE_DIGEST"
    for role in api agent worker; do
      app=$(az containerapp show -g "$GROUP" -n "$VELLUM_NAME-$role" --only-show-errors -o json)
      revision=$(jq -er '.properties.latestReadyRevisionName | strings | select(length > 0)' <<< "$app")
      runtime=$(az containerapp revision show -g "$GROUP" -n "$VELLUM_NAME-$role" \
        --revision "$revision" --only-show-errors -o json)
      jq -e --arg role "$role" --arg image "$expected_image" --arg epoch "$CLAIM_EPOCH" --arg host "$PGHOST" '
        .properties.active and
        (if $role == "worker" then .properties.runningState == "Running" and .properties.replicas >= 1
         else .properties.healthState == "Healthy" end) and
        any(.properties.template.containers[]; .name == "vellum" and .image == $image and
          .args == [$role] and
          any(.env[]; .name == "VELLUM_EXPECTED_DATABASE_HOST" and .value == $host) and
          ($role != "agent" or any(.env[]; .name == "VELLUM_CLAIM_EPOCH" and .value == $epoch)))
      ' <<< "$runtime" >/dev/null || fail "Unqualified $role revision."
      if [[ $role == api ]]; then
        jq -e --arg rev "$revision" '
          [.properties.configuration.ingress.traffic[] | select(.weight > 0)] |
          length == 1 and .[0].revisionName == $rev and .[0].weight == 100
        ' <<< "$app" >/dev/null || fail 'Explicitly promote the qualified API revision first.'
      fi
    done
    ;;
  *) fail 'Unknown print operation.' ;;
esac

tags=$(jq -cn --arg stage "$STAGE" --arg owner "$OWNER" --arg id "$INSTANCE" --arg expires "$EXPIRES" \
  '{project:"vellum", stage:$stage, owner:$owner, instanceId:$id, expiresOn:$expires}')
az deployment group create -g "$GROUP" -n "vellum-fence-${GITHUB_RUN_ID:?}-${GITHUB_RUN_ATTEMPT:?}" \
  --template-file fence.bicep --mode Incremental --only-show-errors -o none \
  --parameters "name=$VELLUM_NAME" "location=$REGION" "tags=$tags" "registryServer=$SERVER" \
  "imageDigest=$FENCE_IMAGE_DIGEST" "postgresHost=$PGHOST" "postgresUser=$PGUSER" \
  "sandboxSecretVersion=${FENCE_SANDBOX_SECRET:-}" \
  "expectedEpoch=${EXPECTED_EPOCH:-}" "claimEpoch=${CLAIM_EPOCH:-}" "restoreActivationEpoch=$activation_epoch"
override=$(mktemp)
trap 'rm -f -- "$override"' EXIT
az containerapp job show -g "$GROUP" -n "$VELLUM_NAME-fence" \
  --query properties.template --only-show-errors -o json |
  jq -e --arg operation "$operation" --arg image "$SERVER/vellum-operations@$FENCE_IMAGE_DIGEST" '
    select(.containers | length == 1 and .[0].name == "fence" and .[0].image == $image and .[0].args == ["status"])
    | .containers[0].args = [$operation]
  ' > "$override" || fail 'Fence job template does not match the signed operations digest.'
run_job "$VELLUM_NAME-fence" 180 --yaml "$override"
if [[ $record_fence == true ]]; then
  printf 'epoch=%s\ninstance=%s\n' "$CLAIM_EPOCH" "$INSTANCE" >> "${GITHUB_OUTPUT:?}"
elif [[ $operation == open-restore ]]; then
  printf 'restored_epoch=%s\nrestored_instance=%s\n' "$CLAIM_EPOCH" "$INSTANCE" >> "${GITHUB_OUTPUT:?}"
fi

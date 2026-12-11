#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=infra/azure-target.sh
source "$(dirname -- "${BASH_SOURCE[0]}")/azure-target.sh"

require_target
[[ $STAGE == sandbox && $GROUP == vellum-sandbox-* ]] || fail 'Teardown is limited to dedicated sandbox groups.'
[[ ${CONFIRM_INSTANCE:-} == "$INSTANCE" ]] || fail 'The protected instance ID must be confirmed.'
if [[ ${TEARDOWN_REASON:-} != failed ]]; then
  (( $(date -u -d "$EXPIRES" +%s) <= $(date +%s) )) || fail 'Sandbox TTL has not elapsed.'
fi

# The identity can exist even when the foundation deployment did not finish.
# Find only its own AcrPull role at the separately approved central ACR.
pull=$(az identity list -g "$GROUP" --only-show-errors -o json |
  jq -c --arg name "$VELLUM_NAME-pull" '[.[] | select(.name == $name)]')
if [[ $pull != '[]' ]]; then
  principal=$(jq -er --arg instance "$INSTANCE" '
    select(length == 1 and .[0].tags.project == "vellum" and .[0].tags.stage == "sandbox" and
      .[0].tags.instanceId == $instance) | .[0].principalId
  ' <<< "$pull") || fail 'The managed identity does not match the sandbox custody tags.'
  : "${APPROVED_ACR_ID:?Set the exact shared ACR resource ID in the protected teardown environment}"
  scope=${APPROVED_ACR_ID,,}
  [[ $principal =~ $uuid &&
    $scope =~ ^/subscriptions/([a-f0-9-]{36})/resourcegroups/[^/]+/providers/microsoft.containerregistry/registries/[a-z0-9]{5,50}$ ]] ||
    fail 'Invalid external pull identity or registry scope.'
  registry_sub=${BASH_REMATCH[1]}
  az resource show --ids "$APPROVED_ACR_ID" --only-show-errors -o json |
    jq -e --arg scope "$scope" --arg region "$REGION" '
      (.id | ascii_downcase) == $scope and .location == $region and
      .tags.project == "vellum" and .tags.stage == "registry"
    ' >/dev/null || fail 'The shared registry does not match the independent scope and custody record.'
  assignments=$(az role assignment list --subscription "$registry_sub" --scope "$APPROVED_ACR_ID" \
    --assignee-object-id "$principal" --only-show-errors -o json |
    jq -r --arg principal "$principal" --arg scope "$scope" '
      .[] | select(.principalId == $principal and (.scope | ascii_downcase) == $scope and
        (.roleDefinitionId | ascii_downcase |
          endswith("/microsoft.authorization/roledefinitions/7f951dda-4ed3-4680-a7ca-43fe172d538d"))) | .id
    ')
  if [[ -n $assignments ]]; then
    [[ $assignments != *$'\n'* && ${assignments,,} == "$scope/providers/microsoft.authorization/roleassignments/"* ]] ||
      fail 'The ACR assignment is ambiguous.'
    az role assignment delete --ids "$assignments" --subscription "$registry_sub" --only-show-errors
  fi
fi
az group delete --name "$GROUP" --yes --only-show-errors
[[ $(az group exists --name "$GROUP" --only-show-errors) == false ]] || fail 'Sandbox group still exists.'

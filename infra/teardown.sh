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

# The central ACR is in a different custody group. Remove only this sandbox's
# outside assignment while the managed identity still exists for comparison.
deployment=$(az deployment group list -g "$GROUP" --only-show-errors \
  --query "[?name=='vellum-foundation'].properties.outputs | [0]" -o json)
assignment=$(jq -r '.pullAssignmentId.value // empty' <<< "$deployment")
if [[ -n $assignment ]]; then
  registry_target
  scope=${assignment%/providers/Microsoft.Authorization/roleAssignments/*}
  [[ ${scope,,} == "/subscriptions/$REGISTRY_SUB/resourcegroups/"*"/providers/microsoft.containerregistry/registries/$REGISTRY" &&
    $scope != "$assignment" ]] || fail 'The retained assignment is not scoped to the expected ACR.'
  principal=$(az identity show -g "$GROUP" -n "$VELLUM_NAME-pull" --query principalId -o tsv --only-show-errors)
  matches=$(az role assignment list --subscription "$REGISTRY_SUB" --scope "$scope" --only-show-errors -o json |
    jq -c --arg id "$assignment" '[.[] | select((.id | ascii_downcase) == ($id | ascii_downcase))]')
  if [[ $matches != '[]' ]]; then
    jq -e --arg principal "$principal" '
     length == 1 and .[0].principalId == $principal and
     (.[0].roleDefinitionId | endswith("/7f951dda-4ed3-4680-a7ca-43fe172d538d"))
    ' <<< "$matches" >/dev/null || fail 'The external assignment is not this sandbox pull identity.'
    az role assignment delete --ids "$assignment" --subscription "$REGISTRY_SUB" --only-show-errors
  fi
fi
az group delete --name "$GROUP" --yes --only-show-errors
[[ $(az group exists --name "$GROUP" --only-show-errors) == false ]] || fail 'Sandbox group still exists.'

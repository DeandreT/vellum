#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=infra/azure-target.sh
source "$(dirname -- "${BASH_SOURCE[0]}")/azure-target.sh"

verb=${1:?Usage: foundation.sh validate|what-if|create PARAMETERS_JSON}
[[ $verb =~ ^(validate|what-if|create)$ ]] || fail 'Unknown ARM operation.'
params=$(realpath -- "${2:?Use a private external ARM deployment parameter file}")
cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
require_live_target

if [[ $STAGE == registry ]]; then
  template=registry
  overrides=()
else
  template=foundation
  overrides=("stage=$STAGE")
  mode=$(jq -er '.parameters.postgresMode.value // "new"' "$params")
  if [[ $mode == new && $STAGE != sandbox ]]; then
    jq -e --arg uuid "$uuid" '
      (.parameters.postgresEntraAdminObjectId.value | strings | test($uuid)) and
      (.parameters.postgresEntraAdminName.value | strings | length > 0)
    ' "$params" >/dev/null || fail 'Persistent PostgreSQL requires the approved Entra administrators group.'
  elif [[ $mode == recovered ]]; then
    recovered=$(jq -er '.parameters.recoveredPostgresName.value | strings | select(length > 0)' "$params")
    id=$(foundation_output postgresSubnet)
    az postgres flexible-server show -g "$GROUP" -n "$recovered" --only-show-errors -o json |
      jq -e --arg subnet "$id" --arg region "$REGION" '
        .location == $region and .network.publicNetworkAccess == "Disabled" and
        (.network.delegatedSubnetResourceId | ascii_downcase) == ($subnet | ascii_downcase)
      ' >/dev/null || fail 'The restored database is not in the approved private subnet.'
  fi
  if [[ $verb == create ]]; then
    environment_id=$(monitor_environment_id)
    environments=$(az resource list -g "$GROUP" --resource-type Microsoft.App/managedEnvironments --only-show-errors -o json)
    existing=$(jq -er --arg id "${environment_id,,}" 'arrays | any(.[]; (.id | ascii_downcase) == $id) | tostring' <<< "$environments")
    if [[ $existing == true ]]; then
      settings=$(environment_diagnostics)
      jq -e 'length == 0' <<< "$settings" >/dev/null ||
        fail 'Suspend diagnostics before updating the foundation. Reapply redaction before resuming collection.'
    fi
  fi
fi

az deployment group "$verb" -g "$GROUP" -n "vellum-$template" --mode Incremental --only-show-errors \
  --template-file "$template.bicep" --parameters "@$params" "name=$VELLUM_NAME" "location=$REGION" \
  "instanceId=$INSTANCE" "owner=$OWNER" "expiresOn=$EXPIRES" "${overrides[@]}"

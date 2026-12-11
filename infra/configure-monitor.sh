#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=infra/azure-target.sh
source "$(dirname -- "${BASH_SOURCE[0]}")/azure-target.sh"
verb=${1:?Usage: configure-monitor.sh suspend OR validate|what-if|apply redaction|alerts PRIVATE_POLICY_JSON}
[[ $verb =~ ^(suspend|validate|what-if|apply)$ ]] || fail 'Unknown monitor operation.'
cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
require_live_target
[[ $STAGE != registry ]] || fail 'Telemetry belongs to a workload group.'

if [[ $verb == suspend ]]; then
  [[ $# == 1 ]] || fail 'Suspend takes no policy or phase.'
  settings=$(environment_diagnostics)
  jq -e 'all(.[]; .name == "vellum-logs" or .name == "vellum-redacted-logs")' <<< "$settings" >/dev/null ||
    fail 'Unexpected diagnostics on this environment; resolve them with their owner before migration.'
  environment_id=$(monitor_environment_id)
  for setting in vellum-logs vellum-redacted-logs; do
    if jq -e --arg name "$setting" 'any(.[]; .name == $name)' <<< "$settings" >/dev/null; then
      az monitor diagnostic-settings delete --resource "$environment_id" --name "$setting" --only-show-errors
    fi
  done
  settings=$(environment_diagnostics)
  jq -e 'length == 0' <<< "$settings" >/dev/null || fail 'Diagnostics are still present; retry before proceeding.'
  printf 'Diagnostics suspended. Previously retained records were not changed.\n'
  exit 0
fi

phase=${2:?}
policy=$(realpath -- "${3:?}")
[[ $phase =~ ^(redaction|alerts)$ ]] || fail 'Unknown monitor phase.'
jq -e --arg id "$INSTANCE" --arg region "$REGION" --arg stage "$STAGE" --arg uuid "$uuid" '
  .instance == $id and .region == $region and .stage == $stage and
  (.retentionDays | type == "number" and floor == . and . >= 30 and . <= 365) and
  ([.maxQueueDepth, .maxQueueAgeSeconds, .maxJobAgeSeconds, .maxReadinessLatencySeconds] |
    all(.[]; type == "number" and floor == . and . > 0)) and
  (.contactDeadlineMinutes | type == "number" and floor == . and . >= 5 and . <= 30) and
  (.expectedAgents | type == "array" and length <= 250 and unique == sort and
    all(.[]; strings | test($uuid))) and
  (if $stage == "sandbox" then true else .expectedAgents != [] end)
' "$policy" >/dev/null || fail 'Telemetry policy is missing an approved scope, retention, threshold or agent roster.'

workspace=$(foundation_output workspaceId)
environment=$(foundation_output environmentName)
[[ $environment == "$VELLUM_NAME-apps" ]] || fail 'Foundation did not publish the approved Container Apps environment.'
settings=$(environment_diagnostics)
jq -e --arg phase "$phase" 'all(.[]; $phase == "alerts" and .name == "vellum-redacted-logs")' <<< "$settings" >/dev/null ||
  fail 'Suspend legacy or active diagnostics before migrating or modifying redaction.'
rule="/subscriptions/$AZURE_SUBSCRIPTION_ID/resourceGroups/$GROUP/providers/Microsoft.Insights/dataCollectionRules/$VELLUM_NAME-redacted-console"
current_workspace=$(az resource show --ids "$workspace" --only-show-errors -o json)
jq -e --arg location "$REGION" --arg workspace "$workspace" \
  --argjson retention "$(jq -r .retentionDays "$policy")" '
    (.id | ascii_downcase) == ($workspace | ascii_downcase) and .location == $location and
    .properties.retentionInDays == $retention
  ' <<< "$current_workspace" >/dev/null || fail 'Workspace region or retention differs from the approved telemetry policy.'

current_rule=$(jq -r '.properties.defaultDataCollectionRuleResourceId // empty' <<< "$current_workspace")
[[ -z $current_rule || ${current_rule,,} == "${rule,,}" ]] || fail 'Do not replace an unrelated workspace transformation.'
if [[ $phase == alerts ]]; then
  [[ ${current_rule,,} == "${rule,,}" ]] || fail 'Attach the redaction rule before enabling diagnostics.'
  action_group=$(jq -er '.actionGroupId' "$policy")
  [[ ${action_group,,} =~ ^/subscriptions/[a-f0-9-]{36}/resourcegroups/[^/]+/providers/microsoft.insights/actiongroups/[^/]+$ ]] ||
    fail 'An approved action group is required for alerts.'
  if [[ $STAGE != sandbox ]]; then
    jq -e '.redactionVerified == true and (.redactionEvidence | strings | startswith("https://"))' "$policy" >/dev/null ||
      fail 'Qualify the redaction with synthetic console and system logs before enabling persistent collection.'
  fi
else
  action_group=''
fi
params=("phase=$phase" "workspaceId=$workspace" "environmentName=$environment" "name=$VELLUM_NAME"
  "location=$REGION" "actionGroupId=$action_group" "expectedAgents=$(jq -c .expectedAgents "$policy")")
for name in maxQueueDepth maxQueueAgeSeconds maxJobAgeSeconds maxReadinessLatencySeconds contactDeadlineMinutes; do
  params+=("$name=$(jq -r --arg name "$name" '.[$name]' "$policy")")
done

if [[ $verb == apply ]]; then
  az deployment group create -g "$GROUP" -n "vellum-monitor-$phase" --template-file monitor.bicep \
    --mode Incremental --parameters "${params[@]}" --only-show-errors -o none
  if [[ $phase == redaction && -z $current_rule ]]; then
    az resource update --ids "$workspace" --set "properties.defaultDataCollectionRuleResourceId=$rule" \
      --only-show-errors -o none
  fi
else
  az deployment group "$verb" -g "$GROUP" -n "vellum-monitor-$phase" --template-file monitor.bicep \
    --mode Incremental --parameters "${params[@]}" --only-show-errors
fi

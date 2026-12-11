#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
temp=$(mktemp -d)
trap 'rm -r -- "$temp"' EXIT
export PATH="$temp:$PATH"
export GROUP=vellum-staging VELLUM_NAME=vellum STAGE=staging REGION=fixture-region
export INSTANCE=00000000-0000-4000-8000-000000000001
export AZURE_SUBSCRIPTION_ID=00000000-0000-4000-8000-000000000002
export AZURE_TENANT_ID=00000000-0000-4000-8000-000000000003
export SOURCE_COMMIT=0000000000000000000000000000000000000004 GITHUB_REPOSITORY=fixture/vellum
export API_REVISION=vellum-api--candidate STABLE_API_REVISION=vellum-api--stable
IMAGE_DIGEST="sha256:$(printf '%064d' 1)"
STABLE_DIGEST="sha256:$(printf '%064d' 2)"
export IMAGE_DIGEST STABLE_DIGEST
export ENVIRONMENT_ID="/subscriptions/$AZURE_SUBSCRIPTION_ID/resourceGroups/$GROUP/providers/Microsoft.App/managedEnvironments/vellum-apps"
export WORKSPACE_ID="/subscriptions/$AZURE_SUBSCRIPTION_ID/resourceGroups/$GROUP/providers/Microsoft.OperationalInsights/workspaces/vellum-logs"
export RULE_ID="/subscriptions/$AZURE_SUBSCRIPTION_ID/resourceGroups/$GROUP/providers/Microsoft.Insights/dataCollectionRules/vellum-redacted-console"
export MUTATIONS="$temp/mutations" SETTINGS="$temp/settings" RULE="$temp/rule" EXISTING=true

cat > "$temp/az" <<'AZURE'
#!/usr/bin/env bash
set -euo pipefail
case "$1 $2 $3" in
  'account show --only-show-errors') jq -n '{id:env.AZURE_SUBSCRIPTION_ID,tenantId:env.AZURE_TENANT_ID}' ;;
  'group show -n') jq -n '{location:env.REGION,tags:{project:"vellum",stage:env.STAGE,owner:"fixture",
    instanceId:env.INSTANCE,expiresOn:"2999-01-01T00:00:00Z"}}' ;;
  'resource list -g') jq -n 'if env.EXISTING == "true" then [{id:env.ENVIRONMENT_ID}] else [] end' ;;
  'resource show --ids')
    [[ $4 == "$WORKSPACE_ID" ]]
    jq -n --arg rule "$(cat "$RULE")" '{id:env.WORKSPACE_ID,location:env.REGION,
      properties:{retentionInDays:30,defaultDataCollectionRuleResourceId:$rule}}'
    ;;
  'resource update --ids')
    [[ $4 == "$WORKSPACE_ID" && $6 == "properties.defaultDataCollectionRuleResourceId=$RULE_ID" ]]
    printf 'attach-rule\n' >> "$MUTATIONS"
    printf '%s\n' "$RULE_ID" > "$RULE"
    ;;
  'rest --method get')
    [[ $EXISTING == true && $5 == "$ENVIRONMENT_ID/providers/Microsoft.Insights/diagnosticSettings?api-version=2021-05-01-preview" ]]
    jq '{value:.}' "$SETTINGS"
    ;;
  'monitor diagnostic-settings delete')
    [[ $5 == "$ENVIRONMENT_ID" && $7 =~ ^vellum-(redacted-)?logs$ ]]
    printf 'delete %s\n' "$7" >> "$MUTATIONS"
    jq --arg name "$7" 'map(select(.name != $name))' "$SETTINGS" > "$SETTINGS.next"
    mv "$SETTINGS.next" "$SETTINGS"
    ;;
  'deployment group show')
    case "$*" in
      *properties.outputs.environmentName.value*) printf 'vellum-apps\n' ;;
      *properties.outputs.workspaceId.value*) printf '%s\n' "$WORKSPACE_ID" ;;
      *) jq -n '{registryName:{value:"vellumregistry"},
        registryServer:{value:"vellumregistry.azurecr.io"},registrySubscription:{value:env.AZURE_SUBSCRIPTION_ID}}' ;;
    esac
    ;;
  'deployment group create')
    case " $* " in
      *' phase=alerts '*) printf 'alerts\n' >> "$MUTATIONS"; printf '[{"name":"vellum-redacted-logs"}]\n' > "$SETTINGS" ;;
      *' phase=redaction '*) printf 'redaction\n' >> "$MUTATIONS" ;;
      *' --template-file foundation.bicep '*) printf 'foundation\n' >> "$MUTATIONS"; : > "$RULE" ;;
      *) exit 2 ;;
    esac
    ;;
  'acr login -n') ;;
  'containerapp revision show')
    if [[ " $* " == *' --revision vellum-api--stable '* ]]; then
      digest=${OBSERVED_STABLE_DIGEST:-$STABLE_DIGEST}
    else
      digest=$IMAGE_DIGEST
    fi
    jq -n --arg image "vellumregistry.azurecr.io/vellum-service@$digest" '
      {properties:{active:true,healthState:"Healthy",template:{containers:[{name:"vellum",args:["api"],image:$image}]}}}'
    ;;
  'containerapp ingress traffic')
    [[ $4 == set && $9 == --revision-weight ]]
    shift 9
    for weight in "$@"; do
      [[ $weight != --* ]] || break
      printf '%s\n' "$weight" >> "$MUTATIONS"
    done
    ;;
  *) printf 'Unexpected fixture Azure command: %s\n' "$*" >&2; exit 2 ;;
esac
AZURE
cat > "$temp/gh" <<'GH'
#!/usr/bin/env bash
[[ $1 == attestation && $2 == verify ]]
GH
cat > "$temp/cosign" <<'COSIGN'
#!/usr/bin/env bash
[[ $1 == verify ]]
COSIGN
chmod 0755 "$temp/az" "$temp/gh" "$temp/cosign"

expect_denial() {
  local message=$1 script=$2
  shift 2
  : > "$MUTATIONS"
  if bash "$root/$script" "$@" >"$temp/refusal" 2>&1; then
    printf 'Unexpected success: %s %s\n' "$script" "$*" >&2
    exit 1
  fi
  grep -Fq "$message" "$temp/refusal" || { cat "$temp/refusal" >&2; exit 1; }
  [[ ! -s $MUTATIONS ]]
}

export API_STABLE_REVISIONS
API_STABLE_REVISIONS=$(jq -cn '{instance:env.INSTANCE,region:env.REGION,stage:env.STAGE,
  revisions:{(env.STABLE_API_REVISION):env.STABLE_DIGEST}}')
export STAGE_APPROVAL
STAGE_APPROVAL=$(jq -cn '{instance:env.INSTANCE,region:env.REGION,qualifiedIn:"sandbox",
  image:env.IMAGE_DIGEST,source:env.SOURCE_COMMIT,expiresOn:"2999-01-01T00:00:00Z",
  evidence:"https://fixture.invalid/prior",maxCanaryPercent:10,canaryObserved:false,
  checks:{identityTls:true,rollback:true,workerDrain:true,agentCompatibility:true,
          restore:true,telemetry:true,budget:true}}')
API_INTENT=rollback API_WEIGHT=100 expect_denial 'missing from the protected prior-stable record' api-traffic.sh
API_INTENT=canary API_WEIGHT=10 STABLE_API_REVISION=vellum-api--unpromoted \
  expect_denial 'missing from the protected prior-stable record' api-traffic.sh
API_INTENT=canary API_WEIGHT=10 OBSERVED_STABLE_DIGEST="$IMAGE_DIGEST" \
  expect_denial 'does not use the previously promoted image' api-traffic.sh
API_INTENT=canary API_WEIGHT=10 bash "$root/api-traffic.sh"
diff -u <(printf 'vellum-api--candidate=10\nvellum-api--stable=90\n') "$MUTATIONS"
: > "$MUTATIONS"
API_INTENT=rollback API_WEIGHT=100 API_REVISION="$STABLE_API_REVISION" IMAGE_DIGEST="$STABLE_DIGEST" \
  bash "$root/api-traffic.sh"
diff -u <(printf 'vellum-api--stable=100\n') "$MUTATIONS"

policy="$temp/policy.json"
parameters="$temp/foundation.json"
jq -n '{instance:env.INSTANCE,region:env.REGION,stage:env.STAGE,retentionDays:30,
  maxQueueDepth:10,maxQueueAgeSeconds:10,maxJobAgeSeconds:10,maxReadinessLatencySeconds:10,
  contactDeadlineMinutes:5,expectedAgents:[env.INSTANCE],
  actionGroupId:("/subscriptions/"+env.AZURE_SUBSCRIPTION_ID+"/resourceGroups/"+env.GROUP+"/providers/Microsoft.Insights/actionGroups/vellum"),
  redactionVerified:true,redactionEvidence:"https://fixture.invalid/redaction"}' > "$policy"
jq -n '{parameters:{postgresEntraAdminObjectId:{value:env.INSTANCE},postgresEntraAdminName:{value:"fixture"}}}' > "$parameters"

printf '[{"name":"vellum-logs"}]\n' > "$SETTINGS"
printf '%s\n' "$RULE_ID" > "$RULE"
expect_denial 'Suspend diagnostics' foundation.sh create "$parameters"
expect_denial 'Suspend legacy or active diagnostics' configure-monitor.sh apply redaction "$policy"
expect_denial 'Suspend legacy or active diagnostics' configure-monitor.sh apply alerts "$policy"
bash "$root/configure-monitor.sh" suspend
bash "$root/configure-monitor.sh" suspend
bash "$root/foundation.sh" create "$parameters"
diff -u <(printf 'delete vellum-logs\nfoundation\n') "$MUTATIONS"
expect_denial 'Attach the redaction rule' configure-monitor.sh apply alerts "$policy"
(
  cd -- "$temp"
  bash "$root/configure-monitor.sh" apply redaction policy.json
  bash "$root/configure-monitor.sh" apply alerts policy.json
)
diff -u <(printf 'redaction\nattach-rule\nalerts\n') "$MUTATIONS"
expect_denial 'Suspend diagnostics' foundation.sh create "$parameters"
expect_denial 'Suspend legacy or active diagnostics' configure-monitor.sh apply redaction "$policy"

printf '[{"name":"unrelated"}]\n' > "$SETTINGS"
expect_denial 'Unexpected diagnostics' configure-monitor.sh suspend
jq -e '.[0].name == "unrelated"' "$SETTINGS" >/dev/null
printf '[]\n' > "$SETTINGS"
: > "$RULE"
EXISTING=false bash "$root/foundation.sh" create "$parameters"
bash "$root/configure-monitor.sh" apply redaction "$policy"
bash "$root/configure-monitor.sh" apply alerts "$policy"
diff -u <(printf 'foundation\nredaction\nattach-rule\nalerts\n') "$MUTATIONS"
printf 'Prior-stable routing and fresh/legacy diagnostic migration contracts passed.\n'

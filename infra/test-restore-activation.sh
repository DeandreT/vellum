#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
# shellcheck source=infra/azure-target.sh
source "$root/infra/azure-target.sh"

INSTANCE=00000000-0000-4000-8000-000000000001
VELLUM_NAME=vellum
host=restored.postgres.database.azure.com
epoch=00000000-0000-4000-8000-000000000002
apps=$(jq -cn --arg instance "$INSTANCE" --arg host "$host" --arg epoch "$epoch" '
  [{name: "vellum-api", tags: {instanceId: $instance, restoredDatabaseHost: $host, restoreActivationEpoch: $epoch}}]
')
[[ $(restore_activation_epoch "$host" <<< "$apps") == "$epoch" ]]
[[ -z $(restore_activation_epoch wrong.postgres.database.azure.com <<< "$apps") ]]
[[ -z $(INSTANCE=wrong restore_activation_epoch "$host" <<< "$apps") ]]
[[ -z $(restore_activation_epoch "$host" <<< "$(jq '.[0].name="vellum-agent"' <<< "$apps")") ]]
[[ -z $(restore_activation_epoch "$host" <<< "$(jq 'del(.[0].tags.restoreActivationEpoch)' <<< "$apps")") ]]

# Exercise the entry point that actually records activation, not just the
# tag reader. An API pinned to the verified candidate advances; Latest does not.
temp=$(mktemp -d)
trap 'rm -r -- "$temp"' EXIT
export PATH="$temp:$PATH"
export AZURE_SUBSCRIPTION_ID=00000000-0000-4000-8000-000000000010
export AZURE_TENANT_ID=00000000-0000-4000-8000-000000000011
export ENTRA_AUDIENCE=00000000-0000-4000-8000-000000000012
export INSTANCE VELLUM_NAME STAGE=sandbox REGION=fixture-region GROUP=vellum-sandbox-fixture
export CLAIM_EPOCH="$epoch" EXPECTED_EPOCH="$epoch" RESTORE_OPEN_INSTANCE="$INSTANCE" RESTORE_OPEN_EPOCH="$epoch"
export RESTORED_HOST="$host" GITHUB_RUN_ID=1 GITHUB_RUN_ATTEMPT=1
export IMAGE_DIGEST=sha256:1111111111111111111111111111111111111111111111111111111111111111
export SOURCE_COMMIT=0000000000000000000000000000000000000001
export DB_VERSION=00000000000000000000000000000001
export STATE_FILE="$temp/applied"
DB_SECRET_VERSIONS=$(jq -cn '{api:env.DB_VERSION,agent:env.DB_VERSION,worker:env.DB_VERSION,migrate:env.DB_VERSION}')
RECOVERY_APPROVAL=$(jq -cn '{
  instance:env.INSTANCE,restoredHost:env.RESTORED_HOST,closedEpoch:env.CLAIM_EPOCH,
  sourceEpoch:"00000000-0000-4000-8000-000000000013",
  referencesSha256:("f"*64),unavailableJournalsHeld:true,readinessReconciled:true,
  sourceFenceClosed:true,previousQueuesIsolated:true
}')
export DB_SECRET_VERSIONS RECOVERY_APPROVAL

cat > "$temp/az" <<'AZURE'
#!/usr/bin/env bash
set -euo pipefail
case "$1 $2" in
  'account show') jq -n '{id:env.AZURE_SUBSCRIPTION_ID,tenantId:env.AZURE_TENANT_ID}' ;;
  'group show') jq -n '{location:env.REGION,tags:{project:"vellum",stage:"sandbox",owner:"fixture",
    instanceId:env.INSTANCE,expiresOn:"2999-01-01T00:00:00Z"}}' ;;
  'acr login') ;;
  'deployment group')
    if [[ $3 == show ]]; then
      case "$*" in
        *properties.outputs.postgresMode.value*) printf 'recovered\n' ;;
        *properties.outputs.postgresHost.value*) printf '%s\n' "$RESTORED_HOST" ;;
        *) jq -n '{registryName:{value:"vellumregistry"},
          registryServer:{value:"vellumregistry.azurecr.io"},registrySubscription:{value:env.AZURE_SUBSCRIPTION_ID}}' ;;
      esac
    else
      [[ $3 == create && " $* " == *' publicIngress=true '* &&
        " $* " == *" restoreActivationEpoch=$CLAIM_EPOCH "* &&
        " $* " == *' stableApiRevision=vellum-api--qualified '* ]]
      printf 'attached\n' > "$STATE_FILE"
    fi
    ;;
  'containerapp list')
    external=false
    [[ ! -s $STATE_FILE ]] || external=true
    jq -n --argjson external "$external" '
      [{name:"vellum-api",tags:{dbSecretVersion:env.DB_VERSION},
        properties:{latestReadyRevisionName:"vellum-api--qualified",
          template:{containers:[{image:("vellumregistry.azurecr.io/vellum-service@"+env.IMAGE_DIGEST)}]},
          configuration:{ingress:{external:$external,traffic:[
            (if env.FIXTURE == "named" then {revisionName:"vellum-api--qualified",weight:100}
             else {latestRevision:true,weight:100} end), {revisionName:"vellum-api--other",weight:0}]}}}},
       {name:"vellum-agent",tags:{dbSecretVersion:env.DB_VERSION},
        properties:{configuration:{ingress:{external:$external,clientCertificateMode:"require"}}}},
       {name:"vellum-worker",tags:{dbSecretVersion:env.DB_VERSION},
        properties:{configuration:{ingress:null},template:{scale:{minReplicas:1}}}}]
    '
    ;;
  *) exit 2 ;;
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
export GITHUB_REPOSITORY=fixture/vellum

if FIXTURE=latest bash "$root/infra/deploy.sh" restore-ingress >"$temp/refusal" 2>&1; then
  exit 1
fi
[[ ! -e $STATE_FILE ]]
FIXTURE=named bash "$root/infra/deploy.sh" restore-ingress
[[ -s $STATE_FILE ]]

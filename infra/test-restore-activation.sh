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
unset ENTRA_SPA_CLIENT_ID
export ENTRA_AUDIENCE=00000000-0000-4000-8000-000000000012
export INSTANCE VELLUM_NAME STAGE=sandbox REGION=fixture-region GROUP=vellum-sandbox-fixture
export CLAIM_EPOCH="$epoch" EXPECTED_EPOCH="$epoch" RESTORE_OPEN_INSTANCE="$INSTANCE" RESTORE_OPEN_EPOCH="$epoch"
export RESTORED_HOST="$host" GITHUB_RUN_ID=1 GITHUB_RUN_ATTEMPT=1
export IMAGE_DIGEST=sha256:1111111111111111111111111111111111111111111111111111111111111111
export SOURCE_COMMIT=0000000000000000000000000000000000000001
export DB_VERSION=00000000000000000000000000000001
export STATE_FILE="$temp/applied"
export ROLE_FIXTURE="$root/infra/test-role-az.py"
export REAL_PYTHON
REAL_PYTHON=$(command -v python3)
# Substitute only the admission module's clock, never its control-plane calls.
cat > "$temp/python3" <<'CLOCK'
#!/usr/bin/env bash
if [[ ${1##*/} != role-admission.py ]]; then exec "$REAL_PYTHON" "$@"; fi
exec "$REAL_PYTHON" - "$@" <<'PY'
import os, runpy, sys
from pathlib import Path
sys.argv.pop(0)
clock = Path(os.environ["STATE_FILE"]).with_suffix(".clock")
now = 0
def advance(seconds):
    global now
    now += seconds
    clock.write_text(str(now))
advance(0)
cli = runpy.run_path(sys.argv[0])["cli"]
cli.__globals__.update(monotonic=lambda: now, sleep=advance)
cli()
PY
CLOCK
chmod +x "$temp/python3"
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
        *properties.outputs.postgresMode.value*)
          if [[ ${FIXTURE:-} == live ]]; then echo new; else echo recovered; fi ;;
        *properties.outputs.postgresHost.value*) printf '%s\n' "$RESTORED_HOST" ;;
        *properties.outputs.vaultUri.value*) printf 'https://fixture.vault.azure.net/\n' ;;
        *) jq -n '{registryName:{value:"vellumregistry"},
          registryServer:{value:"vellumregistry.azurecr.io"},registrySubscription:{value:env.AZURE_SUBSCRIPTION_ID}}' ;;
      esac
    elif [[ ${FIXTURE:-} == isolated || ${FIXTURE:-} == live ]]; then
      if [[ " $* " == *' phase=migration '* ]]; then
        [[ " $* " != *' entraSpaClientId='* ]]
        echo migration >> "$STATE_FILE"
      else
        if [[ ${FIXTURE:-} == live ]]; then
          [[ " $* " == *" imageDigest=$IMAGE_DIGEST "* &&
             " $* " == *" stableApiRevision=vellum-api--qualified "* &&
             " $* " == *" claimEpoch=$CLAIM_EPOCH "* && $EXPECTED_EPOCH != "$CLAIM_EPOCH" ]]
        fi
        [[ " $* " != *' entraSpaClientId='* ]]
        echo application >> "$STATE_FILE"
      fi
    else
      [[ $3 == create && " $* " == *' publicIngress=true '* &&
        " $* " == *" entraSpaClientId=$ENTRA_SPA_CLIENT_ID "* &&
        " $* " == *" restoreActivationEpoch=$CLAIM_EPOCH "* &&
        " $* " == *' stableApiRevision=vellum-api--qualified '* ]]
      printf 'attached\n' > "$STATE_FILE"
    fi
    ;;
  'containerapp list')
    if [[ ${FIXTURE:-} == isolated ]] && ! grep -qs '^application$' "$STATE_FILE"; then
      echo '[]'
      exit
    fi
    external=false
    if [[ ${FIXTURE:-} == live ]] || grep -qs '^attached$' "$STATE_FILE"; then external=true; fi
    jq -n --argjson external "$external" '
      [{name:"vellum-api",tags:{dbSecretVersion:env.DB_VERSION},
        properties:{latestReadyRevisionName:"vellum-api--qualified",
          template:{containers:[{image:("vellumregistry.azurecr.io/vellum-service@"+env.IMAGE_DIGEST)}]},
          configuration:{ingress:{external:$external,traffic:[
            (if env.FIXTURE == "named" or env.FIXTURE == "live" then {revisionName:"vellum-api--qualified",weight:100}
             else {latestRevision:true,weight:100} end), {revisionName:"vellum-api--other",weight:0}]}}}},
       {name:"vellum-agent",tags:{dbSecretVersion:env.DB_VERSION},
        properties:{latestReadyRevisionName:"vellum-agent--qualified",configuration:{ingress:{external:$external,clientCertificateMode:"require"}}}},
       {name:"vellum-worker",tags:{dbSecretVersion:env.DB_VERSION},
        properties:{latestReadyRevisionName:"vellum-worker--qualified",configuration:{ingress:null},template:{scale:{minReplicas:1}}}}]
    '
    ;;
  *) exec python3 "$ROLE_FIXTURE" "$@" ;;
esac
AZURE
cat > "$temp/gh" <<'GH'
#!/usr/bin/env bash
[[ $1 == attestation && $2 == verify ]]
if [[ ${FIXTURE:-} == live ]]; then
  pin=$NEXT_SOURCE
  if [[ $3 == *"@$OLD_IMAGE" ]]; then pin=$PRIOR_SOURCE; fi
  [[ " $* " == *" --source-digest $pin "* ]] || { echo 'Unsigned source pairing' >&2; exit 1; }
fi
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
for invalid in malformed "$nil"; do
  if ENTRA_SPA_CLIENT_ID=$invalid FIXTURE=named bash "$root/infra/deploy.sh" restore-ingress >"$temp/refusal" 2>&1; then
    exit 1
  fi
  grep -q 'Invalid Studio SPA client ID' "$temp/refusal"
  [[ ! -e $STATE_FILE ]]
done
ENTRA_SPA_CLIENT_ID=00000000-0000-4000-8000-000000000014 FIXTURE=named bash "$root/infra/deploy.sh" restore-ingress
grep -qx attached "$STATE_FILE"

export FIXTURE=named API_REVISION=vellum-api--qualified API_WEIGHT=100
export STABLE_API_REVISION=vellum-api--previous STABLE_SOURCE_COMMIT=0000000000000000000000000000000000000002
export FENCED_INSTANCE=$INSTANCE FENCED_EPOCH=$CLAIM_EPOCH
export OLD_IMAGE=sha256:2222222222222222222222222222222222222222222222222222222222222222
export API_INTENT=promote API_STABLE_REVISIONS
API_STABLE_REVISIONS=$(jq -cn '{instance:env.INSTANCE,region:env.REGION,stage:env.STAGE,
  revisions:{(env.STABLE_API_REVISION):env.OLD_IMAGE}}')
traffic() { bash "$root/infra/api-traffic.sh"; }
rollout() { bash "$root/infra/deploy.sh" rollout; }
deny() {
  : > "$STATE_FILE"
  if "$@" > "$temp/refusal" 2>&1; then echo "Unexpected admission: ${FAULT:-live}"; exit 1; fi
  grep -Eq 'Role compatibility could not be established|Unsigned source pairing' "$temp/refusal" ||
    { cat "$temp/refusal"; exit 1; }
  if grep -Eq '^(switch|application|attached)' "$STATE_FILE"; then exit 1; fi
}
: > "$STATE_FILE"
FAULT=delayed traffic
[[ $(cat "$temp/applied.clock") == 600 ]]
diff -u <(printf 'check api qualified\nswitch vellum-api--qualified=100\n') "$STATE_FILE"
previous() {
  API_INTENT=rollback API_REVISION=$STABLE_API_REVISION IMAGE_DIGEST=$OLD_IMAGE SOURCE_COMMIT=$STABLE_SOURCE_COMMIT traffic
}
: > "$STATE_FILE"
previous
diff -u <(printf 'check api previous\nswitch vellum-api--previous=100\n') "$STATE_FILE"
FAULT=wrong-role deny previous
[[ ! -s $STATE_FILE ]]
FAULT=legacy deny previous
echo 'Mock HTTP rollback: qualified previous API alone received 100%; wrong identity and legacy verifier made no switch.'
export API_INTENT=canary API_WEIGHT=15
: > "$STATE_FILE"
traffic
diff -u <(printf 'check api qualified\ncheck api previous\nswitch vellum-api--qualified=15 vellum-api--previous=85\n') "$STATE_FILE"
for fault in missing legacy wrong-role wrong-host stale-epoch stale-execution wrong-image wrong-db \
  wrong-history duplicate empty failed missing-log moved; do
  FAULT=$fault deny traffic
  if [[ $fault == missing-log ]]; then
    [[ $(cat "$temp/applied.clock") == 720 ]]
  else
    [[ $(cat "$temp/applied.clock") == 0 ]]
  fi
done
export FIXTURE=live STABLE_API_REVISION=vellum-api--qualified
export EXPECTED_EPOCH=00000000-0000-4000-8000-000000000099
export PRIOR_SOURCE=$STABLE_SOURCE_COMMIT STABLE_SOURCE_COMMIT=$SOURCE_COMMIT NEXT_SOURCE=$SOURCE_COMMIT
export INCUMBENT_SOURCES
INCUMBENT_SOURCES=$(jq -cn '{agent:env.PRIOR_SOURCE,worker:env.SOURCE_COMMIT}') deny rollout
[[ ! -s $STATE_FILE ]]
INCUMBENT_SOURCES=$(jq -cn '{agent:env.PRIOR_SOURCE,worker:env.PRIOR_SOURCE}')
FAULT=worker deny rollout
if grep -q '^migration' "$STATE_FILE"; then exit 1; fi
: > "$STATE_FILE"
rollout
round() {
  for role in api agent worker; do
    printf 'check %s qualified\ncheck %s planned\n' "$role" "$role"
  done
}
diff -u <(round; printf 'migration\nmigrated\n'; round; echo application) "$STATE_FILE"
echo 'Mixed API A / agent B / worker B qualified before and after migration; deployed A/A/A, no print release. Wrong worker source stopped before migration.'
echo 'Same execution admitted at virtual 600s; missing leg refused at 720s; invalid and duplicate results refused without delay.'
unset STABLE_API_REVISION
export EXPECTED_EPOCH=$CLAIM_EPOCH
export FIXTURE=isolated
FAULT=worker deny rollout
diff -u <(printf 'migration\nmigrated\ncheck api planned\ncheck agent planned\ncheck worker planned\n') "$STATE_FILE"
: > "$STATE_FILE"
rollout
diff -u <(printf 'migration\nmigrated\ncheck api planned\ncheck agent planned\ncheck worker planned\napplication\n') "$STATE_FILE"
echo 'Local role admission: isolated migration before runtime checks; restore, 100% and split routing verified; refusals made no switch.'

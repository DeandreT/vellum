#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
agent=$(realpath -- "${1:?Pass a retained Vellum executable with agent status}")
temp=$(mktemp -d)
trap 'rm -r -- "$temp"' EXIT

export INSTANCE=00000000-0000-4000-8000-000000000001 RESTORE_SOURCE_EPOCH=00000000-0000-4000-8000-000000000002
export CLOSED_EPOCH=00000000-0000-4000-8000-000000000003 JOB_ID=00000000-0000-4000-8000-000000000004
export OPERATOR_ID=00000000-0000-4000-8000-000000000005
export RESTORED_HOST=restored.postgres.database.azure.com
export AZURE_SUBSCRIPTION_ID=00000000-0000-4000-8000-000000000006 AZURE_TENANT_ID=00000000-0000-4000-8000-000000000007
export STAGE=sandbox GROUP=vellum-recovery REGION=fixture-region VELLUM_NAME=vellum
export GITHUB_RUN_ID=1 GITHUB_RUN_ATTEMPT=1 GITHUB_REPOSITORY=fixture/vellum
export SOURCE_COMMIT=0000000000000000000000000000000000000001 DB_SECRET_VERSION=00000000000000000000000000000001
IMAGE_DIGEST="sha256:$(printf '%064d' 1)"
export IMAGE_DIGEST
export MUTATIONS="$temp/mutations"

printf 'disposable test payload\n' > "$temp/payload"
PAYLOAD_DIGEST=$(sha256sum < "$temp/payload" | cut -d ' ' -f1)
export PAYLOAD_DIGEST
endpoint=https://agent.fixture.invalid
jq -cn --arg endpoint "$endpoint" \
  '{unix_ms:1,event:"initialized",version:1,scope:{mode:"agent",endpoint:$endpoint,agent_id:"gateway-a"}}' > "$temp/source"
cp -- "$temp/source" "$temp/gateway-a.jsonl"
inventory() {
  jq -cn --arg endpoint "$endpoint" \
    --arg digest "$(sha256sum < "$temp/gateway-a.jsonl" | cut -d ' ' -f1)" \
    --argjson size "$(wc -c < "$temp/payload")" '
    {instance:env.INSTANCE,restoredHost:env.RESTORED_HOST,sourceEpoch:env.RESTORE_SOURCE_EPOCH,
     closedEpoch:env.CLOSED_EPOCH,job:env.JOB_ID,payloadSha256:env.PAYLOAD_DIGEST,payloadBytes:$size,
     sourceFenced:true,completeJournalCoverage:true,gateways:[{id:"gateway-a",endpoint:$endpoint,sha256:$digest}]}
  ' > "$temp/evidence.json"
}
preflight() {
  python3 "$root/restore-preflight.py" --agent "$agent" --evidence "$temp/evidence.json" \
    --journals "$temp" --payload "$temp/payload"
}
deny_preflight() {
  if preflight > "$temp/denied" 2> "$temp/error"; then
    printf 'Unexpected preflight clearance.\n' >&2
    exit 1
  fi
  [[ ! -s $temp/denied ]]
  grep -Fq "$1" "$temp/error" || { cat "$temp/error" >&2; exit 1; }
}
inventory
cp -- "$temp/payload" "$temp/verified"
printf 'x' | dd of="$temp/payload" bs=1 conv=notrunc status=none
deny_preflight 'restored payload differs'
rm -- "$temp/payload"
deny_preflight 'missing, unreadable or malformed'
mv -- "$temp/verified" "$temp/payload"
rm -- "$temp/gateway-a.jsonl"
deny_preflight 'missing, unreadable or malformed'
cp -- "$temp/source" "$temp/gateway-a.jsonl"
printf '{' >> "$temp/gateway-a.jsonl"
deny_preflight 'retained journal digest differs'
inventory
deny_preflight 'incomplete record'

jq -c '.version=2' "$temp/source" > "$temp/gateway-a.jsonl"
inventory
deny_preflight 'only ordinary v1 gateway journals'

cp -- "$temp/source" "$temp/gateway-a.jsonl"
jq -cn '{unix_ms:2,event:"claim_key",key:"00000000-0000-4000-8000-000000000011"}' >> "$temp/gateway-a.jsonl"
inventory
deny_preflight 'unresolved claim or receipt'
jq -cn '{unix_ms:3,event:"started",job_id:env.JOB_ID,route:"capture",
  destination:{type:"capture_file",directory:"unused"},
  payload:{format:"zpl",bytes:1,sha256:env.PAYLOAD_DIGEST},
  attempt_id:"00000000-0000-4000-8000-000000000012"}' >> "$temp/gateway-a.jsonl"
inventory
deny_preflight 'witnesses a possible handoff'
other_job=00000000-0000-4000-8000-000000000013
jq -c --arg id "$other_job" 'if .event == "started" then .job_id=$id else . end' \
  "$temp/gateway-a.jsonl" > "$temp/resolved"
jq -cn --arg id "$other_job" '
  {unix_ms:4,event:"finished",job_id:$id,outcome:{status:"submitted",evidence:{kind:"capture_file",path:"unused"}}},
  {unix_ms:5,event:"acknowledged",job_id:$id}
' >> "$temp/resolved"
# Gateway A witnessed this job; B completed an unrelated job. Construct raw
# duplicate members without passing the ambiguous object through jq.
jq -c 'if .event=="initialized" then .scope.agent_id="gateway-b" else . end' \
  "$temp/resolved" > "$temp/gateway-b.jsonl"
gateway_b=$(jq -cn --arg endpoint "$endpoint" \
  --arg digest "$(sha256sum < "$temp/gateway-b.jsonl" | cut -d ' ' -f1)" \
  '{id:"gateway-b",endpoint:$endpoint,sha256:$digest}')
inventory_a=$(cat "$temp/evidence.json")
printf '%s,"gateways":[%s]}\n' "${inventory_a%\}}" "$gateway_b" > "$temp/evidence.json"
deny_preflight 'missing, unreadable or malformed'
jq -c --argjson b "$gateway_b" '.gateways += [$b]' <<< "$inventory_a" > "$temp/evidence.json"
deny_preflight 'witnesses a possible handoff'
jq -c --argjson b "$gateway_b" '.gateways = [$b]' <<< "$inventory_a" > "$temp/clean"
sed 's/"id":"gateway-b"/"id":"gateway-a","id":"gateway-b"/' "$temp/clean" > "$temp/evidence.json"
deny_preflight 'missing, unreadable or malformed'
mv -- "$temp/clean" "$temp/evidence.json"
preflight | jq -e '.disposition == "reviewed_no_handoff_candidate"' >/dev/null
printf 'Duplicate gateways and nested ID refused; witnessed A plus clean B refused; B alone produced a candidate.\n'
mv -- "$temp/resolved" "$temp/gateway-a.jsonl"
inventory
jq '.completeJournalCoverage=false' "$temp/evidence.json" > "$temp/incomplete.json"
mv -- "$temp/incomplete.json" "$temp/evidence.json"
deny_preflight 'complete journal coverage review is required'
inventory
jq '.gateways[0].endpoint="https://other.fixture.invalid"' "$temp/evidence.json" > "$temp/wrong-scope.json"
mv -- "$temp/wrong-scope.json" "$temp/evidence.json"
deny_preflight 'scope does not match'
inventory
candidate=$(preflight)
if [[ ${2:-} == --preflight-only ]]; then exit 0; fi
export JOURNAL_REF RECOVERY_JOB_APPROVAL
JOURNAL_REF=$(jq -er '.journalRef' <<< "$candidate")
RECOVERY_JOB_APPROVAL=$(jq -c '.approved=true' <<< "$candidate")

export PATH="$temp:$PATH"
cat > "$temp/az" <<'AZURE'
#!/usr/bin/env bash
set -euo pipefail
case "$1 $2 $3" in
  'account show --only-show-errors') jq -n '{id:env.AZURE_SUBSCRIPTION_ID,tenantId:env.AZURE_TENANT_ID}' ;;
  'group show -n')
    if [[ " $* " == *' tags.recoveryOnly '* ]]; then
      printf 'true\n'
    else
      jq -n '{location:env.REGION,tags:{project:"vellum",stage:env.STAGE,owner:"fixture",
        instanceId:env.INSTANCE,expiresOn:"2999-01-01T00:00:00Z"}}'
    fi
    ;;
  'deployment group show')
    case "$*" in
      *properties.outputs.postgresMode.value*) printf 'recovered\n' ;;
      *properties.outputs.postgresHost.value*) printf '%s\n' "$RESTORED_HOST" ;;
      *properties.outputs.blobUrl.value*) printf 'https://fixture.blob.core.windows.net/artifacts\n' ;;
      *properties.outputs.queueUrl.value*) printf 'https://fixture.queue.core.windows.net/jobs\n' ;;
      *) jq -n '{registryName:{value:"vellumregistry"},
        registryServer:{value:"vellumregistry.azurecr.io"},registrySubscription:{value:env.AZURE_SUBSCRIPTION_ID}}' ;;
    esac
    ;;
  'containerapp list -g') printf '0\n' ;;
  'acr login -n') ;;
  'deployment group create') printf 'deploy recovery\n' >> "$MUTATIONS" ;;
  'containerapp job show') jq -n '{containers:[{name:"recovery",args:["recover-job"],
    image:("vellumregistry.azurecr.io/vellum-service@"+env.IMAGE_DIGEST)}]}' ;;
  'containerapp job start')
    jq -er '.containers[0].args | join(" ")' "${!#}" >> "$MUTATIONS"
    printf 'vellum-recovery-execution\n'
    ;;
  'resource wait --ids') [[ $4 == */jobs/vellum-recovery/executions/vellum-recovery-execution ]] ;;
  'resource show --ids') printf 'Succeeded\n' ;;
  'containerapp revision show') jq -n '{properties:{active:true,healthState:"Healthy",
    template:{containers:[{name:"vellum",args:["api"],image:("vellumregistry.azurecr.io/vellum-service@"+env.IMAGE_DIGEST)}]}}}' ;;
  'containerapp ingress traffic') printf '%s\n' "$*" >> "$MUTATIONS" ;;
  *) printf 'Unexpected Azure command in local fixture.\n' >&2; exit 2 ;;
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

deny_recovery() {
  if RECOVERY_JOB_APPROVAL="$1" RECOVERY_OPERATION=recover-job bash "$root/recover-job.sh" > "$temp/denied" 2> "$temp/error"; then
    printf 'Unreviewed recovery dispatched.\n' >&2
    exit 1
  fi
  grep -Fq 'requires matching independently reviewed restore preflight' "$temp/error" ||
    { cat "$temp/error" >&2; exit 1; }
  [[ ! -e $MUTATIONS ]]
}
deny_recovery ''
deny_recovery "$candidate"
deny_recovery "$RECOVERY_JOB_APPROVAL $RECOVERY_JOB_APPROVAL"
for field in instance restoredHost sourceEpoch closedEpoch job payloadSha256 journalRef; do
  deny_recovery "$(jq -c --arg field "$field" '.[$field]="different"' <<< "$RECOVERY_JOB_APPROVAL")"
done
RECOVERY_OPERATION=recover-job bash "$root/recover-job.sh"
diff -u <(printf 'deploy recovery\nrecover-job %s %s %s %s %s\n' \
  "$JOB_ID" "$CLOSED_EPOCH" "$PAYLOAD_DIGEST" "$OPERATOR_ID" "$JOURNAL_REF") "$MUTATIONS"
: > "$MUTATIONS"
RECOVERY_JOB_APPROVAL='' RECOVERY_OPERATION=hold-restored-job JOURNAL_REF=fixture-witness \
  bash "$root/recover-job.sh"
diff -u <(printf 'deploy recovery\nhold-restored-job %s %s %s fixture-witness\n' \
  "$JOB_ID" "$CLOSED_EPOCH" "$OPERATOR_ID") "$MUTATIONS"

: > "$MUTATIONS"
API_REVISION=vellum-api--previous API_WEIGHT=100 bash "$root/api-traffic.sh"
diff -u <(printf 'containerapp ingress traffic set -g %s -n vellum-api --revision-weight vellum-api--previous=100 --only-show-errors -o none\n' \
  "$GROUP") "$MUTATIONS"
printf 'Restore preflight fails closed; exact review enables one recovery dispatch; HTTP rollback mutates only API traffic.\n'

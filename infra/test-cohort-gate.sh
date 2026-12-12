#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
temp=$(mktemp -d)
trap 'rm -r -- "$temp"' EXIT
export PATH="$temp:$PATH" MUTATIONS="$temp/writes"
export INSTANCE=00000000-0000-4000-8000-000000000001 CLAIM_EPOCH=00000000-0000-4000-8000-000000000002
export AZURE_SUBSCRIPTION_ID=$INSTANCE AZURE_TENANT_ID=$CLAIM_EPOCH
export STAGE=production GROUP=fixture VELLUM_NAME=vellum REGION=fixture PGUSER=fence
export GITHUB_RUN_ID=1 GITHUB_RUN_ATTEMPT=1 GITHUB_REPOSITORY=fixture/vellum
export SOURCE_COMMIT=0000000000000000000000000000000000000001
IMAGE_DIGEST="sha256:$(printf '%064d' 1)"
FENCE_IMAGE_DIGEST="sha256:$(printf '%064d' 2)"
export IMAGE_DIGEST FENCE_IMAGE_DIGEST
cat > "$temp/az" <<'AZ'
#!/usr/bin/env bash
set -euo pipefail
case "$1 $2 $3" in
  'account show --only-show-errors') jq -n '{id:env.INSTANCE,tenantId:env.CLAIM_EPOCH}' ;;
  'group show -n') jq -n '{location:env.REGION,tags:{project:"vellum",stage:env.STAGE,
    owner:"fixture",instanceId:env.INSTANCE,expiresOn:"2999-01-01T00:00:00Z"}}' ;;
  'deployment group show')
    case "$*" in
      *postgresMode.value*) echo new ;;
      *postgresHost.value*) echo fixture.postgres.database.azure.com ;;
      *) jq -n '{registryName:{value:"registry"},registryServer:{value:"registry.azurecr.io"},
         registrySubscription:{value:env.INSTANCE}}' ;;
    esac ;;
  'acr login -n') ;;
  'containerapp show -g') jq -n '{properties:{latestReadyRevisionName:"ready",
    configuration:{ingress:{traffic:[{revisionName:"ready",weight:100}]}}}}' ;;
  'containerapp revision show')
    jq -n --arg role "${7#vellum-}" '{properties:{active:true,replicas:1,runningState:"Running",
      healthState:"Healthy",template:{containers:[{name:"vellum",args:[$role],
      image:("registry.azurecr.io/vellum-service@"+env.IMAGE_DIGEST),
      env:[{name:"VELLUM_EXPECTED_DATABASE_HOST",value:"fixture.postgres.database.azure.com"},
      {name:"VELLUM_CLAIM_EPOCH",value:env.CLAIM_EPOCH}]}]}}}' ;;
  'deployment group create') echo deploy >> "$MUTATIONS" ;;
  'containerapp job show') jq -n '{containers:[{name:"fence",args:["status"],
    image:("registry.azurecr.io/vellum-operations@"+env.FENCE_IMAGE_DIGEST)}]}' ;;
  'containerapp job start') jq -er '.containers[0].args[0]' "${!#}" >> "$MUTATIONS"
    echo vellum-fence-test ;;
  'resource wait --ids') ;;
  'resource show --ids') echo Succeeded ;;
  *) exit 2 ;;
esac
AZ
printf "#!/bin/sh\n[ \"\$1\" = attestation ]\n" > "$temp/gh"
printf "#!/bin/sh\n[ \"\$1\" = verify ]\n" > "$temp/cosign"
chmod +x "$temp"/{az,gh,cosign}
stage=$(jq -cn '
  {instance:env.INSTANCE,image:env.IMAGE_DIGEST,operations:env.FENCE_IMAGE_DIGEST,
    source:env.SOURCE_COMMIT,region:env.REGION,evidence:"https://fixture.invalid/proof"} as $scope |
  {id:"one",hardware:"fixture-profile",printerGroup:"fixture-group"} as $site |
  (["rpoSeconds","rtoSeconds","load","retentionDays","budget","service","support"] |
    map({key:.,value:{unit:"fixture",target:10,direction:(if .=="load" or .=="retentionDays"
      then "min" else "max" end)}}) | from_entries) as $targets |
  ($scope + {approved:true,supportOwner:"fixture",sites:[$site],id:"pilot",
    acceptance:($scope + {measuredIn:"staging",cohort:"pilot",sites:[$site],rollback:true,
      accepted:true,measurements:($targets|map_values({unit:.unit,observed:10}))})}) as $first |
  $scope + {epoch:env.CLAIM_EPOCH,qualifiedIn:"staging",canaryObserved:true,targets:$targets,
    expiresOn:"2999-01-01T00:00:00Z",checks:{identityTls:true,backup:true,rollback:true,
      workerDrain:true,agentCompatibility:true,restore:true,telemetry:true,budget:true},
    pilot:($scope+{site:$site,approved:true,cohortCount:1}),
    cohorts:[$first,($first | .id="second" | .sites[0].id="two" | .acceptance.measuredIn="production")]}')
exercise() {
  local result=$1 record=$2
  export STAGE_APPROVAL PRINT_APPROVAL
  STAGE_APPROVAL=$record
  PRINT_APPROVAL=$(jq -c '{instance,source,image,operations,evidence,epoch,recovery:false,
    journalsReconciled:true,cohort:.cohorts[-1].id,sites:.cohorts[-1].sites}' <<< "$record")
  PRINT_APPROVAL=$(jq -c "${4:-.}" <<< "$PRINT_APPROVAL")
  STAGE_APPROVAL=$(jq -c "${3:-.}" <<< "$record")
  : > "$MUTATIONS"
  if bash "$root/fence-target.sh" open > "$temp/out" 2>&1; then
    [[ $result == allow ]] || { echo "Unexpected acceptance: $3"; exit 1; }
    diff -u <(printf 'deploy\nopen\n') "$MUTATIONS"
  else
    if [[ $result != deny || -s $MUTATIONS ]] || ! grep -q 'Production cohort evidence' "$temp/out"; then
      cat "$temp/out"
      exit 1
    fi
  fi
}
exercise allow "$(jq -c '.cohorts |= .[:1]' <<< "$stage")"
exercise allow "$stage"
for bad in 'https://' 'https://invalid host/proof' 'https://fixture.invalid:bad/proof' \
  'https://fixture.invalid:65536/proof' 'https://fixture.invalid:/proof'; do
  edit=".evidence=\"$bad\""
  exercise deny "$stage" . "$edit"
  exercise deny "$stage" "$edit"
  exercise deny "$stage" ".pilot$edit"
  exercise deny "$stage" ".cohorts[1].acceptance$edit"
done
for edit in 'del(.pilot)' '.pilot.region="wrong"' '.pilot.image="other"' '.checks.backup=false' \
  '.checks.identityTls=false' '.cohorts[0].sites[0].hardware=""' '.cohorts[1].supportOwner=""' \
  '.cohorts[1].sites[0].id="other"' '.cohorts[1].acceptance.cohort="other"' \
  '.cohorts[1].acceptance.rollback=false' '.cohorts[1].acceptance.measuredIn="staging"' \
  '.cohorts[1].acceptance.measurements.load.observed=9' '.targets.budget.target=9' \
  '.cohorts[0].acceptance.measurements.rpoSeconds.observed=11' '.targets.retentionDays.target=11' \
  'del(.cohorts[1].acceptance.measurements.rtoSeconds)' 'del(.targets.service)' \
  '.cohorts[1].acceptance.measurements.support.unit="other"' '.epoch="old"' '.canaryObserved=false'; do
  exercise deny "$stage" "$edit"
done
echo 'Synthetic pilot and expansion reached open; incomplete or mismatched records stopped before fence deployment.'

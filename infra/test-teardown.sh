#!/usr/bin/env bash
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
temp=$(mktemp -d)
trap 'rm -r -- "$temp"' EXIT
export PATH="$temp:$PATH"
export AZURE_SUBSCRIPTION_ID=00000000-0000-4000-8000-000000000001
export AZURE_TENANT_ID=00000000-0000-4000-8000-000000000002
export INSTANCE=00000000-0000-4000-8000-000000000003
export PULL_PRINCIPAL=00000000-0000-4000-8000-000000000004
export GROUP=vellum-sandbox-fixture
export REGION=fixture-region STAGE=sandbox VELLUM_NAME=vellum CONFIRM_INSTANCE="$INSTANCE" TEARDOWN_REASON=failed
export APPROVED_ACR_ID="/subscriptions/$AZURE_SUBSCRIPTION_ID/resourceGroups/vellum-registry/providers/Microsoft.ContainerRegistry/registries/vellumregistry"
export ASSIGNMENT="$APPROVED_ACR_ID/providers/Microsoft.Authorization/roleAssignments/00000000-0000-4000-8000-000000000005"
export MUTATIONS="$temp/mutations"

cat > "$temp/az" <<'AZURE'
#!/usr/bin/env bash
set -euo pipefail
case "$1 $2" in
  'account show') jq -n '{id:env.AZURE_SUBSCRIPTION_ID, tenantId:env.AZURE_TENANT_ID}' ;;
  'group show') jq -n '{location:env.REGION,tags:{project:"vellum",stage:"sandbox",owner:"fixture",
    instanceId:env.INSTANCE,expiresOn:"2000-01-01T00:00:00Z"}}' ;;
  'identity list') jq -n '[{name:"vellum-pull",principalId:env.PULL_PRINCIPAL,
    tags:{project:"vellum",stage:"sandbox",instanceId:(if env.FIXTURE == "unknown-identity" then "other" else env.INSTANCE end)}}]' ;;
  'resource show') jq -n '{id:env.APPROVED_ACR_ID,location:env.REGION,tags:{project:"vellum",
    stage:(if env.FIXTURE == "unknown-registry" then "other" else "registry" end)}}' ;;
  'role assignment')
    if [[ $3 == list ]]; then
      jq -n --arg acrPull "/subscriptions/$AZURE_SUBSCRIPTION_ID/providers/Microsoft.Authorization/roleDefinitions/7f951dda-4ed3-4680-a7ca-43fe172d538d" '
        {id:env.ASSIGNMENT,scope:env.APPROVED_ACR_ID,principalId:env.PULL_PRINCIPAL,roleDefinitionId:$acrPull} as $match
        | [$match, ($match|.id+="wrong-role"|.roleDefinitionId="different-role"),
          ($match|.id+="wrong-scope"|.scope+="/different"),
          ($match|.id+="wrong-principal"|.principalId="other")]
      '
    else
      [[ $3 == delete && $4 == --ids ]]
      printf 'assignment:%s\n' "$5" >> "$MUTATIONS"
    fi
    ;;
  'group delete') printf 'group:%s\n' "$4" >> "$MUTATIONS" ;;
  'group exists') printf 'false\n' ;;
  *) printf 'Unexpected az operation: %s %s\n' "$1" "$2" >&2; exit 1 ;;
esac
AZURE
chmod 0755 "$temp/az"

for fixture in unknown-identity unknown-registry missing-scope; do
  : > "$MUTATIONS"
  scope=$APPROVED_ACR_ID
  [[ $fixture != missing-scope ]] || scope=''
  if FIXTURE="$fixture" APPROVED_ACR_ID="$scope" bash "$root/infra/teardown.sh" >"$temp/result" 2>&1; then
    printf 'Teardown acted without sufficient custody proof: %s\n' "$fixture" >&2
    exit 1
  fi
  [[ ! -s $MUTATIONS ]]
done

FIXTURE=partial-foundation bash "$root/infra/teardown.sh"
diff -u <(printf 'assignment:%s\ngroup:%s\n' "$ASSIGNMENT" "$GROUP") "$MUTATIONS"

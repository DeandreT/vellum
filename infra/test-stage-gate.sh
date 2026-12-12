#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=infra/azure-target.sh
source "$(dirname -- "${BASH_SOURCE[0]}")/azure-target.sh"
# shellcheck source=infra/stage-gate.sh
source "$(dirname -- "${BASH_SOURCE[0]}")/stage-gate.sh"

INSTANCE=00000000-0000-4000-8000-000000000001
REGION=fixture-region
IMAGE_DIGEST=sha256:1111111111111111111111111111111111111111111111111111111111111111
FENCE_IMAGE_DIGEST=sha256:2222222222222222222222222222222222222222222222222222222222222222
SOURCE_COMMIT=0000000000000000000000000000000000000001
STAGE=staging
API_WEIGHT=10

STAGE_APPROVAL=$(jq -cn \
  --arg instance "$INSTANCE" --arg region "$REGION" --arg image "$IMAGE_DIGEST" \
  --arg operations "$FENCE_IMAGE_DIGEST" --arg source "$SOURCE_COMMIT" '
  {instance:$instance, region:$region, image:$image, operations:$operations, source:$source,
   qualifiedIn:"sandbox", expiresOn:"2999-01-01T00:00:00Z", evidence:"https://fixture.invalid/evidence",
   maxCanaryPercent:10, canaryObserved:false,
   checks:{identityTls:true, rollback:true, workerDrain:true, agentCompatibility:true, restore:true,
           telemetry:true, budget:true}}')

expect_denial() {
  if (STAGE_APPROVAL="$1" require_stage_approval "$2") >/dev/null 2>&1; then
    printf 'Stage gate incorrectly allowed %s\n' "$2" >&2
    exit 1
  fi
}

require_stage_approval deploy
require_stage_approval canary
expect_denial "$STAGE_APPROVAL" promote
expect_denial "$(jq -c '.image="wrong"' <<< "$STAGE_APPROVAL")" deploy
expect_denial "$(jq -c '.operations="wrong"' <<< "$STAGE_APPROVAL")" deploy
expect_denial "$(jq -c '.region="wrong"' <<< "$STAGE_APPROVAL")" deploy
expect_denial "$(jq -c '.qualifiedIn="production"' <<< "$STAGE_APPROVAL")" deploy
expect_denial "$(jq -c '.expiresOn="2000-01-01T00:00:00Z"' <<< "$STAGE_APPROVAL")" deploy
expect_denial "$(jq -c '.checks.identityTls=false' <<< "$STAGE_APPROVAL")" deploy
expect_denial "$(jq -c '.checks.budget=false' <<< "$STAGE_APPROVAL")" deploy
expect_denial "$(jq -c '.maxCanaryPercent=5' <<< "$STAGE_APPROVAL")" canary

STAGE=production
STAGE_APPROVAL=$(jq -c '.qualifiedIn="staging" | .canaryObserved=true' <<< "$STAGE_APPROVAL")
require_stage_approval promote
expect_denial "$STAGE_APPROVAL" release
expect_denial "$(jq -c '.pilot={cohortCount:2,approved:true,evidence:"https://fixture.invalid"}' <<< "$STAGE_APPROVAL")" release
STAGE_APPROVAL=$(jq -c '.pilot={cohortCount:1,approved:true,evidence:"https://fixture.invalid"}' <<< "$STAGE_APPROVAL")
require_stage_approval release
printf 'Protected predecessor, digest, canary and pilot controls passed.\n'

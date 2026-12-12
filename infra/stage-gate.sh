#!/usr/bin/env bash
# Source after azure-target.sh and after confirming target and artifact.
require_stage_approval() {
  local action=$1 previous=sandbox
  [[ $STAGE != sandbox ]] || return 0
  [[ $STAGE != production ]] || previous=staging

  jq -e --arg target "$INSTANCE" --arg region "$REGION" --arg prior "$previous" \
    --arg image "$IMAGE_DIGEST" --arg operations "${FENCE_IMAGE_DIGEST:-}" \
    --arg commit "$SOURCE_COMMIT" --arg action "$action" --arg weight "${API_WEIGHT:-0}" \
    --argjson now "$(date +%s)" '
    .instance == $target and .region == $region and .qualifiedIn == $prior and
    .image == $image and .source == $commit and
    (if $operations == "" then true else .operations == $operations end) and
    (.expiresOn | strings | fromdateiso8601 > $now) and
    (.evidence | strings | startswith("https://")) and
    (.checks | .identityTls == true and .rollback == true and .workerDrain == true and
      .agentCompatibility == true and .restore == true and .telemetry == true and .budget == true) and
    (if $action == "canary" then
      (.maxCanaryPercent | numbers | . >= 1 and . <= 50 and floor == . and . >= ($weight | tonumber))
     elif $action == "promote" or $action == "release" then .canaryObserved == true
     else true end) and
    (if $prior == "staging" and $action == "release" then
      .pilot.cohortCount == 1 and .pilot.approved == true and
      (.pilot.evidence | strings | startswith("https://"))
     else true end)
  ' <<< "${STAGE_APPROVAL:?The protected predecessor and cohort qualification record is required}" >/dev/null ||
    fail 'The protected qualification record is expired, incomplete, or belongs to different artifacts or scope.'
}

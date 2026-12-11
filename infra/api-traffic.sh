#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=infra/azure-target.sh
source "$(dirname -- "${BASH_SOURCE[0]}")/azure-target.sh"
# shellcheck source=infra/stage-gate.sh
source "$(dirname -- "${BASH_SOURCE[0]}")/stage-gate.sh"

require_live_target
verify_artifact vellum-service "${IMAGE_DIGEST:-}"
: "${API_REVISION:?}" "${API_WEIGHT:?}"
[[ $API_REVISION == "$VELLUM_NAME-api--"* && $API_WEIGHT =~ ^([1-9]|[1-9][0-9]|100)$ ]] ||
  fail 'Set a named API revision and a 1–100 percent weight.'
intent=${API_INTENT:?Set canary, promote or rollback}
case "$intent" in
  canary)
    (( API_WEIGHT < 100 )) || fail 'A canary must preserve stable traffic.'
    require_stage_approval canary
    ;;
  promote)
    (( API_WEIGHT == 100 )) || fail 'Promotion requires 100 percent named traffic.'
    require_stage_approval promote
    ;;
  rollback) (( API_WEIGHT == 100 )) || fail 'Rollback returns all traffic to the verified revision.' ;;
  *) fail 'Unknown API traffic operation.' ;;
esac
check_revision() {
  az containerapp revision show -g "$GROUP" -n "$VELLUM_NAME-api" --revision "$1" --only-show-errors -o json |
    jq -e --arg image "$2" '.properties.active and .properties.healthState == "Healthy" and
      any(.properties.template.containers[]; .name == "vellum" and
        .args == ["api"] and .image == $image)' >/dev/null
}
check_revision "$API_REVISION" "$IMAGE" || fail 'Requested API revision is not healthy or does not use the verified image.'

prior_stable_image() {
  local digest
  digest=$(jq -er --arg instance "$INSTANCE" --arg region "$REGION" --arg stage "$STAGE" --arg rev "$1" '
    select(.instance == $instance and .region == $region and .stage == $stage) |
    .revisions[$rev] | strings | select(test("^sha256:[a-f0-9]{64}$"))
  ' <<< "${API_STABLE_REVISIONS:-null}") || fail 'Fallback revision is missing from the protected prior-stable record.'
  printf '%s/vellum-service@%s\n' "$SERVER" "$digest"
}

weights=("$API_REVISION=$API_WEIGHT")
if [[ $intent == rollback ]]; then
  [[ $(prior_stable_image "$API_REVISION") == "$IMAGE" ]] ||
    fail 'Rollback requires the recorded revision and its exact previously promoted image.'
elif [[ $intent == canary ]]; then
  [[ ${STABLE_API_REVISION:-} == "$VELLUM_NAME-api--"* && $STABLE_API_REVISION != "$API_REVISION" ]] ||
    fail 'A canary needs a distinct healthy stable revision.'
  stable_image=$(prior_stable_image "$STABLE_API_REVISION")
  check_revision "$STABLE_API_REVISION" "$stable_image" ||
    fail 'Stable revision is not healthy or does not use the previously promoted image.'
  weights+=("$STABLE_API_REVISION=$((100 - API_WEIGHT))")
fi
az containerapp ingress traffic set -g "$GROUP" -n "$VELLUM_NAME-api" \
  --revision-weight "${weights[@]}" --only-show-errors -o none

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
candidate=$IMAGE
stable=''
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
  stable=$(verified_incumbent_image api "$STABLE_API_REVISION" "${STABLE_SOURCE_COMMIT:?}")
  [[ $stable == "$stable_image" ]] || fail 'Stable revision does not use the previously promoted image.'
  weights+=("$STABLE_API_REVISION=$((100 - API_WEIGHT))")
fi
timeout 24m python3 "$(dirname -- "${BASH_SOURCE[0]}")/role-admission.py" traffic \
  "$(foundation_output postgresHost)" "$(foundation_output vaultUri)" "$candidate" "$stable"
az containerapp ingress traffic set -g "$GROUP" -n "$VELLUM_NAME-api" \
  --revision-weight "${weights[@]}" --only-show-errors -o none

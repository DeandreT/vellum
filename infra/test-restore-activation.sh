#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=infra/azure-target.sh
source "$(dirname -- "${BASH_SOURCE[0]}")/azure-target.sh"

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

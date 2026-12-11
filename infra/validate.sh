#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
temp=$(mktemp -d)
trap 'rm -r -- "$temp"' EXIT

for template in infra/*.bicep; do
  # Fail on warnings as well as compiler errors; the whole module graph is included.
  if ! lint=$(bicep lint "$template" 2>&1) || [[ -n $lint ]]; then
    printf '%s\n' "$lint" >&2
    exit 1
  fi
  bicep build "$template" --outfile "$temp/$(basename "${template%.bicep}").json"
done
python3 infra/test-contract.py "$temp"

actionlint .github/workflows/azure-*.yml
for script in infra/*.sh; do bash -n "$script"; done
if command -v shellcheck >/dev/null; then shellcheck -x infra/*.sh; fi
bash infra/test-print-fence.sh "${1:-}"

#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
bin=${1:?Usage: bash infra/tools.sh BIN_DIR [bicep|cosign|actionlint]}
case "${2:-bicep}" in
  bicep)
    mkdir -p "$bin"
    temp=$(mktemp)
    trap 'rm -f -- "$temp"' EXIT
    curl -fsSL --retry 3 --max-time 120 \
      https://github.com/Azure/bicep/releases/download/v0.49.2/bicep-linux-x64 -o "$temp"
    printf '0ab9de90c2493f206f8281bae74f9ee2d5ed3605548dab1adf41fef185e1f7c5  %s\n' "$temp" |
      sha256sum --check --strict
    install -m 0755 "$temp" "$bin/bicep"
    ;;
  cosign|actionlint) bash scripts/ci-tool.sh "$2" "$bin" ;;
  *) exit 2 ;;
esac

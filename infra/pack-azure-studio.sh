#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
[[ ! -e .azure-studio ]] || { echo 'Use a clean image build context.' >&2; exit 1; }
temp=$(mktemp -d)
trap 'rm -r -- "$temp"' EXIT
auth=crates/web/enterprise-auth
studio=$temp/studio

docker buildx build --platform linux/amd64 --target studio-export \
  --output "type=local,dest=$studio" -f service/Dockerfile .

# Warm only the locked packages on a connected builder. A preseeded cache
# with npm_config_offline=true needs no registry step.
if [[ ${npm_config_offline:-} != true ]]; then
  mkdir "$temp/seed"
  cp "$auth/package.json" "$auth/package-lock.json" "$temp/seed/"
  npm ci --prefix "$temp/seed" --ignore-scripts --no-audit --no-fund
fi
npm_config_offline=true bash "$auth/pack.sh" "$studio"
test -s "$studio/THIRD-PARTY-NOTICES/msal.json"
mkdir .azure-studio
mkdir .azure-studio/THIRD-PARTY-NOTICES
cp -R "$studio/enterprise-auth" .azure-studio/
cp "$studio/THIRD-PARTY-NOTICES/msal.json" .azure-studio/THIRD-PARTY-NOTICES/

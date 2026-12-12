#!/usr/bin/env bash
set -euo pipefail

asset=${1:?Usage: verify-release-asset.sh ASSET REF COMMIT_SHA}
ref=${2:?Specify refs/tags/vVERSION or a rehearsal branch ref}
sha=${3:?Specify the expected source commit}
repo=DeandreT/vellum
workflow="$repo/.github/workflows/release.yml"
identity="https://github.com/$workflow@$ref"
issuer=https://token.actions.githubusercontent.com

if [[ ! $sha =~ ^[0-9a-f]{40}$ ]]; then
  printf 'Expected a full Git commit SHA.\n' >&2
  exit 1
fi

gh attestation verify "$asset" --repo "$repo" \
  --cert-identity "$identity" --cert-oidc-issuer "$issuer" \
  --source-ref "$ref" --source-digest "$sha" --deny-self-hosted-runners \
  --predicate-type https://slsa.dev/provenance/v1
cosign verify-blob --bundle "$asset.sigstore.json" \
  --certificate-identity "$identity" --certificate-oidc-issuer "$issuer" \
  --certificate-github-workflow-repository "$repo" \
  --certificate-github-workflow-ref "$ref" --certificate-github-workflow-sha "$sha" "$asset"

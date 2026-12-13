#!/usr/bin/env bash
set -euo pipefail

source_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
studio_dir="${1:?expected the built Vellum studio directory}"
test -f "$studio_dir/index.html"
stage="$(mktemp -d)"
trap 'rm -rf -- "$stage"' EXIT

cp "$source_dir/package.json" "$source_dir/package-lock.json" "$stage/"
npm ci --prefix "$stage" --ignore-scripts --no-audit --no-fund
assets="$studio_dir/enterprise-auth"
mkdir -p "$assets/vendor/msal-browser" "$assets/vendor/msal-common"
cp "$source_dir/browser.mjs" "$source_dir/session.mjs" "$source_dir/redirect.html" "$assets/"
cp -R "$stage/node_modules/@azure/msal-browser/dist/." "$assets/vendor/msal-browser/"
cp -R "$stage/node_modules/@azure/msal-common/dist-browser/." "$assets/vendor/msal-common/"
cp "$stage/node_modules/@azure/msal-browser/LICENSE" "$assets/vendor/msal-browser/"
cp "$stage/node_modules/@azure/msal-common/LICENSE" "$assets/vendor/msal-common/"

# The image and portable archive share the same inventory and vendor licenses.
mkdir -p "$studio_dir/THIRD-PARTY-NOTICES"
node - "$source_dir/package-lock.json" "$studio_dir" <<'NODE'
const { readFileSync, writeFileSync } = require("node:fs");
const { createHash } = require("node:crypto");
const { join } = require("node:path");
const [, , lock, studio] = process.argv;
const { packages } = JSON.parse(readFileSync(lock, "utf8"));
const notices = ["msal-browser", "msal-common"].map(folder => {
    const name = `@azure/${folder}`;
    const { version, resolved, integrity, license } = packages[`node_modules/${name}`];
    const licensePath = `enterprise-auth/vendor/${folder}/LICENSE`;
    const licenseSha256 = createHash("sha256").update(readFileSync(join(studio, licensePath))).digest("hex");
    return { name, version, registryArchive: resolved, registryIntegrity: integrity,
        license, licensePath, licenseSha256 };
});
writeFileSync(join(studio, "THIRD-PARTY-NOTICES/msal.json"), JSON.stringify(notices, null, 2) + "\n");
NODE

#!/usr/bin/env bash
set -euo pipefail

output=$(realpath "${1:?Usage: smoke-release.sh OUTPUT_DIR}")
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
version=$(bash scripts/release-version.sh)
name="vellum-v$version"
temp=$(mktemp -d)
trap 'rm -r -- "$temp"' EXIT
mkdir -p "$temp/native" "$temp/site/studio"

(
  cd "$output"
  sha256sum --check --strict SHA256SUMS
)
tar -xzf "$output/$name-linux-x86_64.tar.gz" -C "$temp/native"
tar -xzf "$output/$name-web.tar.gz" -C "$temp/site/studio"
for bundle in "$temp/native" "$temp/site/studio"; do
  notices="$bundle/THIRD-PARTY-NOTICES"
  grep -Fq 'GNU GENERAL PUBLIC LICENSE' "$bundle/LICENSE"
  grep -Fq 'Redistributions in binary form must reproduce' "$notices"/tiny-skia-*/LICENSE
  grep -Fq 'International Business Machines' "$notices"/font8x8-*/GLYPH-ATTRIBUTION.md
  test -s "$notices/rust-standard-library/COPYRIGHT-library.html"
  test -s "$notices/LICENSES.txt"
  cmp crates/formats/assets/carlito/OFL.txt "$notices/Carlito-OFL.txt"
done
test -s "$temp/site/studio/THIRD-PARTY-NOTICES/trunk-LICENSE-MIT"
for file in browser.mjs session.mjs redirect.html; do
  cmp "crates/web/enterprise-auth/$file" "$temp/site/studio/enterprise-auth/$file"
done
(
  cd "$temp/site/studio"
  grep -Fq '/enterprise-auth/vendor/msal-common/index-browser.mjs' index.html
  # MSAL Browser 5.31.2 and Common 16.18.0: inventory and all vendored files,
  # including both MIT texts. Recompute from the locked npm archives on upgrade.
  echo 'e54216e52b75d0cd2cf3e1301dd9b0226206d0b8af4f09423c7450d98ab3f0c6  THIRD-PARTY-NOTICES/msal.json' | sha256sum --check --strict
  vendor=$(find enterprise-auth/vendor -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum | sha256sum)
  if [[ ${vendor%% *} != 118282cc6847758a290338c0a541fc20fe78e097b7be1286241b956c123acced ]]; then
    echo 'The packaged MSAL files differ from the locked distributions.' >&2
    exit 1
  fi
)
grep -Fq 'The author disclaims copyright' "$temp/native/THIRD-PARTY-NOTICES"/libsqlite3-sys-*/SQLITE-NOTICE.txt
grep -Fq 'Community Data License Agreement' "$temp/native/THIRD-PARTY-NOTICES"/webpki-roots-*/LICENSE
test -s "$temp/native/integrations/README.md"
test -s "$temp/native/integrations/fixtures/wms-cartons.mapping.json"
env -u VELLUM_FIXTURE_PUBLICATION python3 -X utf8 integrations/tests/wms_contract.py "$temp/native/vellum-integrations"
(
  cd "$temp/native"
  docs=(RELEASING.md ARCHITECTURE.md)
  if grep -Fq '(PILOT.md)' README.md; then
    docs+=(PILOT.md)
  fi
  if grep -Fq '(PRINTING.md)' README.md; then
    docs+=(PRINTING.md)
  fi
  for doc in "${docs[@]}"; do
    if [[ ! -s $doc ]]; then
      printf 'Missing README link target: %s\n' "$doc" >&2
      exit 1
    fi
  done
  cli_version=$(./vellum --version)
  if [[ ${cli_version##* } != "$version" ]]; then
    printf 'Unexpected CLI version: %s (expected %s)\n' "$cli_version" "$version" >&2
    exit 1
  fi
  ./vellum compile examples/carton-4x6.vellum --data examples/carton-data.json \
    --format zpl --dpi 203 --output "$temp/carton.zpl"
  grep -Fx '^XA' "$temp/carton.zpl"
)

# Xvfb cannot present through a hardware Vulkan driver on hosted runners.
mesa_drivers=(/usr/share/vulkan/icd.d/lvp_icd*.json)
if [[ ! -f ${mesa_drivers[0]} ]]; then
  printf 'Install Mesa Lavapipe to smoke-test the desktop studio.\n' >&2
  exit 1
fi
env -u WAYLAND_DISPLAY -u XDG_RUNTIME_DIR -u XDG_SESSION_TYPE -u DBUS_SESSION_BUS_ADDRESS \
  VK_DRIVER_FILES="${mesa_drivers[0]}" MESA_VK_WSI_DEBUG=sw \
  xvfb-run -a -s '-screen 0 1600x1000x24' \
    bash -euo pipefail -s -- "$temp/native/vellum-desktop" "$temp/desktop.log" <<'BASH'
"$1" > "$2" 2>&1 &
desktop=$!
trap 'kill "$desktop" 2>/dev/null || true; wait "$desktop" 2>/dev/null || true' EXIT
if ! timeout 30 xdotool search --sync --onlyvisible --name "^Vellum Desktop" ||
  ! kill -0 "$desktop"; then
  printf 'The packaged desktop studio did not open its window.\n' >&2
  cat "$2" >&2
  exit 1
fi
BASH

# Mount under a subpath so root-relative Trunk URLs fail this check.
python3 scripts/smoke-web.py "$temp/site"

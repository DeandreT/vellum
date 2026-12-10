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
(
  cd "$temp/native"
  [[ $(./vellum --version) == "vellum $version" ]]
  ./vellum compile examples/carton-4x6.vellum --data examples/carton-data.json \
    --format zpl --dpi 203 --output "$temp/carton.zpl"
  grep -Fxq '^XA' "$temp/carton.zpl"
)

env -u WAYLAND_DISPLAY -u XDG_RUNTIME_DIR -u XDG_SESSION_TYPE -u DBUS_SESSION_BUS_ADDRESS \
  xvfb-run -a bash -euo pipefail -c '
    "$1" > "$2" 2>&1 &
    desktop=$!
    trap '\''kill "$desktop" 2>/dev/null || true; wait "$desktop" 2>/dev/null || true'\'' EXIT
    if ! timeout 30 xdotool search --sync --onlyvisible --name "^Vellum Desktop"; then
      cat "$2" >&2
      exit 1
    fi
    kill -0 "$desktop"
  ' bash "$temp/native/vellum-desktop" "$temp/desktop.log"

# Mount under a subpath so root-relative Trunk URLs fail this check.
python3 scripts/smoke-web.py "$temp/site"

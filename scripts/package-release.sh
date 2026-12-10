#!/usr/bin/env bash
set -euo pipefail

output=$(realpath -m "${1:?Usage: package-release.sh OUTPUT_DIR [CARGO_TARGET_DIR]}")
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
target=$(realpath -m "${2:-target}")
version=$(bash scripts/release-version.sh)
name="vellum-v$version"
if [[ $(uname -s) != Linux || $(uname -m) != x86_64 ]]; then
  printf 'The native release kit is built on Linux x86-64.\n' >&2
  exit 1
fi
mkdir -- "$output"
stage=$(mktemp -d)
trap 'rm -r -- "$stage"' EXIT

cargo build --locked --release -p cli -p desktop --target-dir "$target"
mkdir -p "$stage/native"
install -m 0755 "$target/release/vellum" "$target/release/vellum-desktop" "$stage/native"
cp LICENSE README.md RELEASING.md ARCHITECTURE.md "$stage/native/"
cp -R examples "$stage/native/"

# Trunk invokes Cargo itself; keep its target files in the same checkout's build area.
(
  cd crates/web
  CARGO_TARGET_DIR="$target" trunk build --release --locked --public-url ./ --dist "$stage/web"
)
cp LICENSE "$stage/web/"

tar -czf "$output/$name-linux-x86_64.tar.gz" -C "$stage/native" .
tar -czf "$output/$name-web.tar.gz" -C "$stage/web" .
(
  cd "$output"
  sha256sum "$name-linux-x86_64.tar.gz" "$name-web.tar.gz" > SHA256SUMS
)

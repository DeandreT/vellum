#!/usr/bin/env bash
set -euo pipefail

tool=${1:?Usage: ci-tool.sh trunk|cosign|actionlint|cargo-about INSTALL_DIR}
bin_dir=${2:?Specify an installation directory}
member=$tool

case "$tool" in
  trunk)
    # Keep the generated bootstrap's notice in scripts/release-notices in sync.
    release=trunk-rs/trunk/releases/download/v0.22.2
    asset=trunk-x86_64-unknown-linux-gnu.tar.gz
    digest=26fca8a9952e46cd7d8b8b9a2e2c1786c090fc14b8e10b6678ab4d0f9f1a385f
    ;;
  cosign)
    release=sigstore/cosign/releases/download/v3.1.6
    asset=cosign-linux-amd64
    digest=318a99ade4156a0c4113aa983b46c0a0830fa7896a096c63121ee47b610a94c6
    ;;
  actionlint)
    release=rhysd/actionlint/releases/download/v1.7.12
    asset=actionlint_1.7.12_linux_amd64.tar.gz
    digest=8aca8db96f1b94770f1b0d72b6dddcb1ebb8123cb3712530b08cc387b349a3d8
    ;;
  cargo-about)
    release=EmbarkStudios/cargo-about/releases/download/0.9.3
    case "$(uname -s)" in
      MINGW*|MSYS*)
        asset=cargo-about-0.9.3-x86_64-pc-windows-msvc.tar.gz
        digest=9e2942533ef1c592c4a70bdb384cae1550a3f5fc9ae40379b6662e3d2f16fe02
        tool=cargo-about.exe
        ;;
      *)
        asset=cargo-about-0.9.3-x86_64-unknown-linux-musl.tar.gz
        digest=3ad1e94ea1e63d69d1961f4fb15ccbbe9575d906111f96d2cb4dce6df48f71b4
        ;;
    esac
    member="${asset%.tar.gz}/$tool"
    ;;
  *) printf 'Unknown CI tool: %s\n' "$tool" >&2; exit 1 ;;
esac

temp=$(mktemp -d)
trap 'rm -r -- "$temp"' EXIT
curl --fail --silent --show-error --location --retry 3 --max-time 180 \
  "https://github.com/$release/$asset" --output "$temp/$asset"
printf '%s  %s\n' "$digest" "$temp/$asset" | sha256sum --check --strict
mkdir -p "$bin_dir"
if [[ $asset == *.tar.gz ]]; then
  tar -xzf "$temp/$asset" -C "$temp" "$member"
  asset=$member
fi
install -m 0755 "$temp/$asset" "$bin_dir/$tool"

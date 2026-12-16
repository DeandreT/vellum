#!/usr/bin/env bash
set -euo pipefail

output=${1:?Usage: package-licenses.sh OUTPUT_DIR TARGET CRATE_OR_MANIFEST...}
target=${2:?Specify a Rust target triple}
shift 2
(( $# > 0 ))
jq_args=()
case "$(uname -s)" in
  MINGW*|MSYS*)
    output=$(cygpath -u "$output")
    jq_args+=(--binary)
    ;;
esac
output=$(realpath -m "$output")
temp=$(mktemp -d)
trap 'rm -r -- "$temp"' EXIT
reports=()
carlito=false
for crate_or_manifest in "$@"; do
  case "$crate_or_manifest" in
    */Cargo.toml) manifest=$crate_or_manifest ;;
    *) manifest="crates/$crate_or_manifest/Cargo.toml" ;;
  esac
  case "$manifest" in
    crates/cli/Cargo.toml|crates/desktop/Cargo.toml|crates/web/Cargo.toml) carlito=true ;;
  esac
  report="$temp/${#reports[@]}.json"
  cargo-about generate --locked --fail --target "$target" --manifest-path "$manifest" \
    --config scripts/release-licenses.toml --format json --output-file "$report"
  reports+=("$report")
done

mkdir -- "$output"
jq "${jq_args[@]}" -ers '
  [ .[].licenses[] | {
      id, text,
      crates: [.used_by[].crate | select(.source != null) | "\(.name) \(.version)"]
    } | select(.crates | length > 0) ]
  | group_by([.id, .text])
  | map({id: .[0].id, text: .[0].text, crates: (map(.crates) | add | unique)})
  | sort_by(.crates[0], .id, .text)[]
  | "=== \(.crates | join(", ")) (\(.id)) ===\n\n\(.text)\n"
' "${reports[@]}" > "$output/LICENSES.txt"

# Keep the verbatim notices from the same resolved crate sources as well.
jq "${jq_args[@]}" -ers '
  [ .[].licenses[].used_by[].crate | select(.source != null)
    | [.name, .version, (.manifest_path | gsub("\\\\"; "/"))] ]
  | unique[] | @tsv
' "${reports[@]}" > "$temp/crates.tsv"
shopt -s nullglob
while IFS=$'\t' read -r crate version manifest; do
  if (( ${#jq_args[@]} )); then
    manifest=$(cygpath -u "$manifest")
  fi
  source_dir=${manifest%/*}
  crate_dir="$output/$crate-$version"
  notices=("$source_dir"/{LICENSE*,NOTICE*,COPYING*,COPYRIGHT*})
  if (( ${#notices[@]} )); then
    mkdir -- "$crate_dir"
    cp -R -- "${notices[@]}" "$crate_dir/"
  fi
  case "$crate" in
    font8x8)
      cp -- "$source_dir/README.md" "$crate_dir/GLYPH-ATTRIBUTION.md"
      ;;
    libsqlite3-sys)
      # The integration client links the bundled SQLite amalgamation.
      awk '/^\*\*\*\*\*\*/ {exit} {print}' "$source_dir/sqlite3/sqlite3.h" > "$crate_dir/SQLITE-NOTICE.txt"
      grep -Fq 'The author disclaims copyright' "$crate_dir/SQLITE-NOTICE.txt"
      ;;
    freetype-sys)
      # The binding can fall back to linking its bundled FreeType C library.
      (
        cd "$source_dir/freetype2"
        year=$(sed -En '1s/.*\(([0-9]{4})-.*/\1/p' docs/CHANGES)
        [[ $year =~ ^[0-9]{4}$ ]]
        mkdir -- "$crate_dir/freetype2"
        cp --parents LICENSE.TXT docs/FTL.TXT docs/GPLv2.TXT src/bdf/README src/pcf/README \
          "$crate_dir/freetype2/"
        printf 'Portions of this software are copyright © %s The FreeType Project (www.freetype.org). All rights reserved.\n' \
          "$year" > "$crate_dir/freetype2/NOTICE.txt"
        awk '{print} /\*\// {exit}' src/gzip/zlib.h > "$crate_dir/freetype2/ZLIB-NOTICE.txt"
        awk '{print} /\*\// {exit}' src/autofit/ft-hb.c > "$crate_dir/freetype2/HARFBUZZ-NOTICE.txt"
      )
      ;;
  esac
done < "$temp/crates.tsv"

sysroot=$(rustc --print sysroot)
if (( ${#jq_args[@]} )); then
  sysroot=$(cygpath -u "${sysroot%$'\r'}")
fi
rust_docs="$sysroot/share/doc/rust"
mkdir -- "$output/rust-standard-library"
cp -R -- "$rust_docs/COPYRIGHT-library.html" "$rust_docs/licenses" "$output/rust-standard-library/"

# The embedded faces are workspace assets, not Cargo dependencies.
if [[ $carlito == true ]]; then
  test -s crates/formats/assets/carlito/OFL.txt
  cp -- crates/formats/assets/carlito/OFL.txt "$output/Carlito-OFL.txt"
fi

#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."

case $# in
  0)
    version=$(cargo metadata --locked --no-deps --format-version 1 |
      jq -er '.packages[] | select(.name == "cli") | .version')
    ;;
  3)
    if [[ $1 != --channel ]]; then
      printf 'Usage: %s [--channel VERSION TAG]\n' "$0" >&2
      exit 1
    fi
    version=$2
    ;;
  *)
    printf 'Usage: %s [--channel VERSION TAG]\n' "$0" >&2
    exit 1
    ;;
esac

number='(0|[1-9][0-9]*)'
if [[ ! $version =~ ^$number\.$number\.$number(-rc\.$number)?$ ]]; then
  printf 'Expected MAJOR.MINOR.PATCH or MAJOR.MINOR.PATCH-rc.N, got %s\n' "$version" >&2
  exit 1
fi
if (( $# == 0 )); then
  printf '%s\n' "$version"
elif [[ $3 != "v$version" ]]; then
  printf 'The tag must match workspace version v%s.\n' "$version" >&2
  exit 1
elif [[ $version == 0.* || $version == *-rc.* ]]; then
  printf 'prerelease\n'
else
  printf 'stable\n'
fi

# Vellum carton-label compatibility

Vellum's reference workflow covers one 4 × 6 in warehouse carton label,
rendered from typed data to ZPL at 203 dpi. The two studios can open and edit
the built-in Shipping carton draft, preview it, and save the exact output or
a revision package. The CLI can also bind a separate data record, inspect and
compile a revision, and send the ZPL to an explicitly configured raw TCP address.

## Reference label and compatibility

- [Carton template](examples/carton-4x6.vellum) and [data record](examples/carton-data.json):
  101.6 × 152.4 mm, 812 × 1218 dots at 203 dpi. GS1-128 encodes AI `00` and
  SSCC `000123456789012343`; its human-readable text is
  `(00)000123456789012343`. The identifier is a string. Preserve its leading
  zeros and check digit. Invalid or missing required data blocks print and
  rendered export.
- `.vellum` template schema 1 and `.vpack` package format 1 are compatible
  across the pilot, release candidate, and 1.0 releases for the supported
  carton and bin labels. An unchanged template produces the same package
  bytes, and its manifest identifies the exact canonical template bytes by
  length and SHA-256. Editing draft defaults changes that revision;
  preview-only data can change the rendered bytes without changing it. The built-in
  studio draft uses the sample record as template defaults. Its revision
  differs from packaging the bare example in the CLI, but both produce the
  same ZPL when given the same data and DPI.
- A dry run returns the compiled payload's SHA-256 and byte count without
  opening a printer connection. Raw TCP (default port 9100) sends those bytes
  to the named destination. `sent_to_stream` is a software delivery receipt;
  it does not confirm paper output, a physical scanner read, or printer-side
  acceptance. Vellum does not automatically retry an ambiguous write.
  ZPL for this fixture uses printer-resident fonts and does not encode the
  2.5 mm media gap; gap configuration and font metrics are device-dependent.

## Studios and CLI

- **CLI:** `vellum` (`vellum.exe` on Windows). The reference carton sequence is
  `inspect`, `compile`, `package`, and `print --dry-run` or `print --tcp`.
- **Desktop:** GPUI `vellum-desktop` (`vellum-desktop.exe` on Windows). Open the Shipping
  carton sample, inspect or edit layers and bindings, export a `.vellum`,
  `.vpack` or ZPL file, or send the selected ZPL to a configured TCP address.
  The desktop needs X11 or Wayland with Vulkan on Linux, or a Windows
  desktop session with a working Direct3D 11 device and DirectWrite.
- **Web:** Static Leptos/WASM studio served over HTTP or HTTPS. Open the same
  sample, edit and preview it, and download artifacts. Label files and edits
  stay in the tab; download a draft before closing it. Raw TCP printing is a
  CLI and desktop feature.

## Tested release environments

The public pilot and signed release candidate preview established these
verification environments. Use the same matrix to verify Vellum 1.0 downloads:

- **Linux x86-64 archive:** Arch Linux x86-64 (glibc 2.44); GPUI on X11 with
  Mesa software Vulkan. Verify startup, carton preview, file export, and raw
  TCP delivery to a loopback capture.
- **Static web archive:** Chromium 158 and Firefox 161 on Arch Linux, each
  with a clean profile. Serve WASM as `application/wasm` and test under a
  subpath. Verify a carton deep link, searchable preview, binding edits,
  and `.vpack` download and re-open.
- **Data and output:** Open genuine files from 0.1.0, 0.2.0, and 0.9.0. An
  unchanged carton or bin revision preserves its canonical bytes and
  manifest digest when repacked. The reference carton's ZPL and dry-run and
  loopback byte counts and hashes match across releases.

Windows x64 is a separate qualification target; these Linux and browser
results do not establish Windows runtime coverage. Native Wayland, Linux
hardware acceleration, other OS or browser versions, and physical print and
scanner behavior are outside this verification matrix.
Other render formats and the [import subsets](README.md#importing-existing-labels)
remain available. The matrix makes no printer-model interoperability, USB
or CUPS/IPP end-user support, or unattended retry guarantees.

## Install and switch verified releases

The Bash instructions below install the Linux x86-64 and web archives.

Follow [Verify a download](RELEASING.md#verify-a-download) to obtain the native
and web archives, `SHA256SUMS`, and the matching `.sigstore.json` bundles for
the version you want. Keep them together under `downloads/1.0.0` for the
example below. Use `scripts/verify-release-asset.sh` from a reviewed Vellum
source checkout. The install resolves the version tag to its source commit,
verifies private copies against that ref and commit, then extracts and
activates the verified native and web archives together. The signed manifest
may also list other platforms; this installer checks the two tarballs it
stages.

Define these helpers in Bash:

```bash
downloads=/absolute/path/to/downloads
verifier=/absolute/path/to/reviewed-vellum/scripts/verify-release-asset.sh
install_parent=${XDG_DATA_HOME:-"$HOME/.local/share"}
version=1.0.0
number='(0|[1-9][0-9]*)'
release_version="^$number\\.$number\\.$number(-rc\\.$number)?$"

init_prefix() {
    local dir
    mkdir -p -- "$install_parent" &&
        dir=$(mktemp -d "$install_parent/vellum.XXXXXXXX") &&
        mkdir "$dir/versions" "$dir/site" &&
        ln -s ../current/web "$dir/site/studio" &&
        printf '%s\n' "$dir"
}

stage_version() (
    version=$1 sha=$2
    [[ "$version" =~ $release_version && "$sha" =~ ^[0-9a-f]{40}$ ]] || exit 1
    : "${prefix:?Initialize the Vellum install prefix first}"
    slot="$prefix/versions/$version"
    test ! -e "$slot" && test ! -L "$slot" || exit 1
    stage=$(mktemp -d "$prefix/versions/.stage.XXXXXXXX") || exit 1
    trap 'rm -r -- "$stage"' EXIT
    mkdir "$stage/downloads" "$stage/release" \
        "$stage/release/native" "$stage/release/web" || exit 1
    cd "$stage/downloads" || exit 1

    native="vellum-v$version-linux-x86_64.tar.gz"
    web="vellum-v$version-web.tar.gz"
    for asset in SHA256SUMS "$native" "$web"; do
        cp "$downloads/$version/$asset" "$downloads/$version/$asset.sigstore.json" . &&
            bash "$verifier" "$asset" "refs/tags/v$version" "$sha" || exit 1
    done
    awk -v native="$native" -v web="$web" '
        NF != 2 || length($1) != 64 || $1 ~ /[^0-9a-f]/ ||
            $2 !~ /^[A-Za-z0-9._-]+$/ || $0 != ($1 "  " $2) { exit 1 }
        $2 == native || $2 == web { seen[$2]++; print }
        END { if (seen[native] != 1 || seen[web] != 1) exit 1 }
    ' SHA256SUMS > staged.sha256 || {
        printf 'Invalid checksum manifest: expected one canonical entry for each tarball.\n' >&2
        exit 1
    }
    sha256sum --strict --check staged.sha256 &&
        tar -xzf "$native" -C "$stage/release/native" &&
        tar -xzf "$web" -C "$stage/release/web" &&
        test "$("$stage/release/native/vellum" --version)" = "vellum $version" &&
        test -f "$stage/release/web/index.html" &&
        touch "$stage/release/.complete" &&
        mv -T "$stage/release" "$slot"
)

activate_version() (
    [[ "$1" =~ $release_version ]] || exit 1
    : "${prefix:?Initialize the Vellum install prefix first}"
    test -f "$prefix/versions/$1/.complete" || exit 1
    stage=$(mktemp -d "$prefix/.activate.XXXXXXXX") || exit 1
    trap 'rm -f -- "$stage/current"; rmdir -- "$stage"' EXIT
    ln -s "versions/$1" "$stage/current" &&
        mv -Tf "$stage/current" "$prefix/current"
)
```

For a clean install, create the prefix and activate 1.0.0:

```bash
test -r "$verifier" &&
    release_sha=$(gh api "repos/DeandreT/vellum/commits/refs/tags/v$version" --jq .sha) &&
    prefix=$(init_prefix) &&
    stage_version "$version" "$release_sha" &&
    activate_version "$version" &&
    printf 'Vellum install prefix: %s\n' "$prefix"
```

Use `$prefix/current/native/vellum` and `$prefix/current/native/vellum-desktop`.
Serve `$prefix/site` over HTTP bound to loopback and open `/studio/`; for
example: `python3 -m http.server 8080 --bind 127.0.0.1 --directory "$prefix/site"`.
Keep this prefix path for future switches. In a new Bash session, define the
helpers again and set `prefix` to that existing path. Save templates and
packages outside its version directories.

To keep 0.9.0 available for rollback, put its verified download set under
`downloads/0.9.0` and stage it with the same functions:

```bash
previous=0.9.0
previous_sha=$(gh api "repos/DeandreT/vellum/commits/refs/tags/v$previous" --jq .sha) &&
    stage_version "$previous" "$previous_sha"
```

Save studio drafts and close both studios before switching. Run
`activate_version 0.9.0` to roll back, or `activate_version 1.0.0` to return.
Reopen the web studio with a clean profile so cached assets from one version
do not mix with the other. Switching never unpacks over an active release.

### Verify an upgrade and rollback

1. With both verified releases staged, activate 0.9.0. Start with the carton
   and bin `.vellum` files shipped in the earlier releases and the `.vpack`
   copies made by those releases. Save their file hashes. Record
   `vellum --version`, the canonical byte count and SHA-256 from
   `vellum inspect` on each package, and the reference ZPL and dry-run receipt.
2. Save any studio drafts, close the desktop and browser tab, and run
   `activate_version 1.0.0`. Check the reported version, inspect both old
   files for each template, and repackage to new paths. Require the same
   canonical bytes and hash for each unchanged template. Compile the old
   carton package with the reference data at 203 dpi and compare the ZPL
   with the 0.9.0 file using `cmp`. Check the dry-run and loopback receipts
   against the bytes. Exercise the desktop and browser targets
   above using the downloaded assets.
3. Close the studios, run `activate_version 0.9.0`, and check the version.
   Re-open both 1.0 repacks in the old CLI and compile the carton
   again. The manifest and ZPL must still agree with step 1, and the old
   input files must retain their original hashes. Re-open the desktop and
   load the web studio with fresh profiles to confirm both old studios still
   launch from the switched prefix.

### Check Linux label and asset compatibility for a candidate

Use a disposable install prefix and stage the verified 1.0.0 and candidate
archives with the installer above. Give the check an activation wrapper
that loads the reviewed installer functions (including `release_version`),
sets `prefix=$1`, and calls `activate_version "$2"`. Use a private scratch
directory outside the install prefix:

```bash
python3 scripts/check-linux-label-upgrade.py --prefix "$prefix" \
    --activate /absolute/path/to/activate-wrapper \
    --baseline-slot 1.0.0 --candidate-slot 2.0.0-rc.1 \
    --candidate-version 2.0.0-rc.1 --scratch /absolute/path/to/private-scratch \
    --font qualification/f03/fonts/VellumF03Latin.ttf
```

To check interrupted staging with existing labels, stage only 1.0.0 first.
Add `--interrupt-stage` and `--retry-stage` with executable wrapper paths.
Both receive `PREFIX SLOT`. The first must stop staging after native
extraction but before publication, verify the interruption and return zero.
The second calls `stage_version` with the pinned candidate commit. Between
them the check requires failed candidate activation, unchanged files and a
working 1.0.0 export. Without these wrappers the receipt skips this step.

The check uses the installed CLIs to reopen, repackage and export editable
labels with artwork and a portable font. It verifies the original files'
hashes, expects 1.0.0 to refuse the schema-2 files, and leaves the prefix
on 1.0.0. Keep the JSON receipt alongside archive verification and
interrupted-staging evidence. The check does not verify signatures, send
print jobs or exercise application state outside these files.

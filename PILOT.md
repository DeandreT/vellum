# Vellum carton-label compatibility

The 0.2.0 pilot covers one 4 × 6 in warehouse carton label, rendered from
typed data to ZPL at 203 dpi. The two studios can open and edit the built-in
Shipping carton draft, preview it, and save the exact output or a revision
package. The CLI can also bind a separate data record, inspect and compile a
revision, and send the ZPL to an explicitly configured raw TCP address.

## Reference label and compatibility

- [Carton template](examples/carton-4x6.vellum) and [data record](examples/carton-data.json):
  101.6 × 152.4 mm, 812 × 1218 dots at 203 dpi. GS1-128 encodes AI `00` and
  SSCC `000123456789012343`; its human-readable text is
  `(00)000123456789012343`. The identifier is a string. Preserve its leading
  zeros and check digit. Invalid or missing required data blocks print and
  rendered export.
- `.vellum` template schema 1 and `.vpack` package format 1 are the pilot file
  formats. For an unchanged template, packaging produces the same bytes, and
  the manifest identifies the exact canonical template bytes by length and
  SHA-256. Editing draft defaults changes that revision; preview-only data
  can change the rendered bytes without changing the revision. The built-in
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

## Pilot surfaces

- **CLI:** Source-built `vellum` on Linux. The supported carton sequence is
  `inspect`, `compile`, `package`, and `print --dry-run` or `print --tcp`.
- **Linux desktop:** Source-built GPUI `vellum-desktop`. Open the Shipping
  carton sample, inspect or edit layers and bindings, export a `.vellum`,
  `.vpack` or ZPL file, or send the selected ZPL to a configured TCP address.
  The native shell requires a working Vulkan and Linux display stack.
- **Web:** Static Leptos/WASM studio served over HTTP or HTTPS. Open the same
  sample, edit and preview it, and download artifacts. Label files and edits
  stay in the tab; download a draft before closing it. Raw TCP printing is a
  CLI and desktop feature.

Other render formats, bin and pallet samples, and the [import subsets](README.md#importing-existing-labels)
remain available. The pilot does not qualify interoperability with all printer
models, media profiles, symbologies, import file variants or production queues.
It does not qualify USB or CUPS/IPP as end-user print paths, unattended retries,
non-Linux desktop builds, or a production browser and distribution matrix.

## 0.9.0 candidate targets

The candidate keeps the 203 dpi carton workflow and adds qualification of
downloaded releases. These are test targets pending artifact evidence:

- **Linux x86-64 archive:** CLI on Arch Linux x86-64; GPUI on the same system
  with X11 and Mesa software Vulkan. Verify startup, carton preview, exact
  file export and loopback TCP through the desktop's print control.
- **Static web archive:** Chromium 158 and Firefox 161 on Linux, each with a
  clean browser profile. Serve the archive with `application/wasm` for WASM
  files and test under a subpath. Verify the carton deep link and searchable
  preview, edit a binding, and download and re-open a `.vpack`. Browser edits
  and uploaded files stay local to the tab.
- **Data and output:** Read schema-1 `.vellum` and format-1 `.vpack` from
  0.1.0 and 0.2.0. Repack unchanged carton and bin revisions without changing
  their canonical template bytes or manifest digest. A package repacked
  without edits must reopen in the previous release after rollback. Preserve
  the reference carton's exact 203 dpi ZPL, including the AI `00` and the
  SSCC's leading zeros, and the matching dry-run and loopback receipts.

Native Wayland, hardware acceleration, other Linux distributions or
architectures, other browser versions, and real printer/scan quality are
outside this target matrix. The import subsets and other formats remain
available under the pilot's limits.

### Install and switch downloaded releases

Follow [Verify a download](https://github.com/DeandreT/vellum/blob/main/RELEASING.md#verify-a-download)
to obtain the archives, `SHA256SUMS` and the matching `.sigstore.json` bundles.
Keep each version's downloads in its own directory (for example,
`downloads/0.2.0`). Use `scripts/verify-release-asset.sh` from the reviewed
release tooling checkout. The example resolves each tag to its source commit,
verifies staged copies and only then extracts and runs them. Use the real
published 0.2.0 and 0.9.0 downloads for a distribution result.

```bash
downloads=/absolute/path/to/downloads
verifier=/absolute/path/to/reviewed-vellum/scripts/verify-release-asset.sh

init_prefix() {
    local dir
    dir=$(mktemp -d) &&
        mkdir "$dir/versions" "$dir/site" &&
        ln -s ../current/web "$dir/site/studio" &&
        printf '%s\n' "$dir"
}

stage_version() (
    version=$1 sha=$2
    [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && "$sha" =~ ^[0-9a-f]{40}$ ]] || exit 1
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
    sha256sum --strict --check SHA256SUMS &&
        tar -xzf "$native" -C "$stage/release/native" &&
        tar -xzf "$web" -C "$stage/release/web" &&
        test "$("$stage/release/native/vellum" --version)" = "vellum $version" &&
        test -f "$stage/release/web/index.html" &&
        touch "$stage/release/.complete" &&
        mv -T "$stage/release" "$slot"
)

activate_version() (
    [[ "$1" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || exit 1
    test -f "$prefix/versions/$1/.complete" || exit 1
    stage=$(mktemp -d "$prefix/.activate.XXXXXXXX") || exit 1
    trap 'rm -f -- "$stage/current"; rmdir -- "$stage"' EXIT
    ln -s "versions/$1" "$stage/current" &&
        mv -Tf "$stage/current" "$prefix/current"
)

test -r "$verifier" &&
    pilot_sha=$(gh api repos/DeandreT/vellum/commits/refs/tags/v0.2.0 --jq .sha) &&
    candidate_sha=$(gh api repos/DeandreT/vellum/commits/refs/tags/v0.9.0 --jq .sha) &&
    prefix=$(init_prefix) &&
    stage_version 0.2.0 "$pilot_sha" &&
    stage_version 0.9.0 "$candidate_sha" &&
    activate_version 0.2.0
```

Use `$prefix/current/native/vellum` and `$prefix/current/native/vellum-desktop`.
Serve `$prefix/site` over HTTP bound to loopback and open `/studio/`; for
example: `python3 -m http.server 8080 --bind 127.0.0.1 --directory "$prefix/site"`.
Keep all retained templates, packages and test output outside the version
directories.

### Verify an upgrade and rollback

1. Start with genuine 0.1.0 and 0.2.0 `.vellum` and `.vpack` files for the
   carton and bin. Save their file hashes. On 0.2.0, record `vellum --version`,
   the manifest byte count and SHA-256 from `vellum inspect` on each retained
   package, and the reference carton ZPL and dry-run receipt.
2. Save any studio drafts, close the desktop and browser tab, and run
   `activate_version 0.9.0`. Check the reported version, inspect both old
   files for each template, and repackage to new paths. Require the same
   canonical bytes and hash for each unchanged template. Compile the old
   carton package with the reference data at 203 dpi and compare the ZPL
   with the 0.2.0 file using `cmp`. Check the dry-run and loopback receipts
   against the bytes. Exercise the candidate desktop and browser targets
   above using the downloaded assets.
3. Close the studios, run `activate_version 0.2.0`, and check the version.
   Re-open both candidate repacks in the old CLI and compile the carton
   again. The manifest and ZPL must still agree with step 1, and the old
   input files must retain their original hashes. Re-open the desktop and
   load the web studio with fresh profiles to confirm both old studios still
   launch from the switched prefix.

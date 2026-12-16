# Vellum releases

The release workflow builds three archives. Published releases retain the assets
listed on their individual release pages.

- **Linux x86-64 tarball:** `vellum`, `vellum-desktop`, `vellum-integrations`,
  and example labels.
  Built on Ubuntu 24.04 with glibc. The desktop studio needs X11 or Wayland,
  XKB and fontconfig libraries, and a working Vulkan driver.
- **Windows x64 ZIP:** `vellum.exe`, `vellum-desktop.exe`,
  `vellum-integrations.exe`, its adjacent `Vellum.OleDbBridge.exe`,
  and example labels.
  Built with MSVC on GitHub-hosted Windows Server 2025. It links the MSVC
  runtime statically and uses Windows system libraries. The desktop studio
  uses Direct3D 11, DXGI, DirectWrite, and DirectComposition. The CI extracted
  CLI test is on Server 2025; it doesn't establish Windows 11 compatibility.
- **Web tarball:** HTML, CSS, JavaScript, and WebAssembly. Serve over HTTP;
  the archive can be mounted at a subpath.

All archives include Vellum's `LICENSE` and `THIRD-PARTY-NOTICES/`. The latter
contains license texts for the locked Rust dependencies of each target,
upstream notice and copyright files, and Rust standard library notices. The
web archive also includes the license for the Trunk bootstrap in `index.html`.
For the embedded Carlito Regular and Bold faces, see
`THIRD-PARTY-NOTICES/Carlito-OFL.txt` for the copyright and full SIL Open
Font License 1.1. Hosted Studio serves the same file under its Studio root.

The web package build needs Node.js and npm (lockfile v3). The release script
runs `bash crates/web/enterprise-auth/pack.sh STUDIO_ROOT` from the repository
root after Trunk and Rust notice generation. For a separate Studio build, pass
the directory containing the built `index.html` after each Trunk build. Use
registry access or a populated npm cache with `npm_config_offline=true`.
The packer runs `npm ci` in a temporary directory with lifecycle scripts disabled.
`THIRD-PARTY-NOTICES/msal.json` records the locked packages and the hashes of
their MIT texts in `enterprise-auth/vendor/{msal-browser,msal-common}/LICENSE`.

Ordinary static hosting still supports a subpath such as `/studio/`. For
enterprise sign-in, serve the complete `enterprise-auth/` directory at
`/enterprise-auth/` on the same HTTPS origin, including JavaScript modules
with a JavaScript MIME type. Register that origin's `/enterprise-auth/redirect.html`
as the redirect URI. Serving the files only under `/studio/enterprise-auth/`
does not provide the required root URLs.

Run `vellum-integrations --help` (or `.\vellum-integrations.exe --help`) from
the extracted native archive. See [the integration guide](integrations/README.md)
for service configuration and synthetic mappings; use the extracted executable
in place of the Cargo build path shown in the guide. Package smoke tests run
the extracted client against a synthetic jobs API on loopback and disposable
SQLite, without deploying a service or contacting a printer.

The Windows ZIP builds the first-party OLE DB bridge from source for .NET
Framework 4.8. Its extracted smoke starts the bridge without opening a
provider connection. Administrators provision MSOLEDBSQL19 separately.
Linux ODBC uses the system `libodbc.so.2` and an administrator-provisioned
driver. Neither archive redistributes database providers or fixture drivers.

## Verify a download

Use a current GitHub CLI, authenticated with `gh auth login`, and Cosign 3.
Download the archive and its matching `.sigstore.json` bundle from the
[GitHub release](https://github.com/DeandreT/vellum/releases). Get the verification
script from the reviewed source repository. For example, for the Linux archive:

```sh
(
  set -eu
  tag=v0.2.0
  asset="vellum-$tag-linux-x86_64.tar.gz"
  gh release download "$tag" -R DeandreT/vellum -p "$asset" -p "$asset.sigstore.json"
  sha=$(gh api "repos/DeandreT/vellum/commits/refs/tags/$tag" --jq .sha)
  bash scripts/verify-release-asset.sh "$asset" "refs/tags/$tag" "$sha"
  mkdir vellum
  tar -xzf "$asset" -C vellum
  ./vellum/vellum --version
)
```

For the browser studio, use `vellum-$tag-web.tar.gz` as `asset` and serve the
extracted files instead of running the CLI. For a manual Windows install, use
Bash (such as Git Bash), `gh`, and Cosign to verify
`vellum-$tag-windows-x86_64.zip` and its bundle. Once verified, extract the ZIP
using Explorer or PowerShell's `Expand-Archive` and run
`.\vellum.exe --version` or `.\vellum-desktop.exe` from that folder.

Both checks must succeed before extracting a download: the native GitHub attestation
must match the bytes, repository, release workflow, ref, and source commit;
the Cosign bundle must match the same bytes, GitHub Actions workflow identity,
OIDC issuer, repository, ref, and source commit. `SHA256SUMS` is also attested
and signed. Verify it the same way before using
`sha256sum --check --strict SHA256SUMS` with every archive listed in it.

## Stage and switch Windows ZIPs

For releases that include the Windows x64 ZIP, keep the ZIP, `SHA256SUMS`,
and their matching `.sigstore.json` bundles together. With PowerShell 7.4+,
GitHub CLI and Cosign on PATH, use `scripts/install-windows.ps1` from the
reviewed source. Set `$version` to the release version without `v` (for example,
`2.0.0-rc.1`), and
`$downloads` to the directory containing the four files:

```powershell
$helper = 'C:\path\to\reviewed-vellum\scripts\install-windows.ps1'
$root = Join-Path $env:LOCALAPPDATA 'Vellum\Install'
& $helper -Action Stage -InstallRoot $root -Version $version -Downloads $downloads &&
    & $helper -Action Activate -InstallRoot $root -Version $version
$active = & $helper -Action Current -InstallRoot $root
& (Join-Path $active 'vellum.exe') --version
```

Staging verifies both signed files against the release tag and commit and
checks the exact ZIP checksum before extracting. Staging never switches the
active version. Close the studios before switching; to roll back, use
`Activate` with a previously verified and staged version. `Current` resolves
the active directory for the CLI and `vellum-desktop.exe`. Both actions check
the executables against the hashes recorded when the signed ZIP was staged.
Keep the install root private to your account; these local receipts detect
damaged executables and are not signatures. If a slot has an invalid receipt
or executable, stage the verified ZIP again in a fresh root. Keep user labels
and revision packages outside `versions`; switching does not rewrite them.

For a nonpublishing rehearsal, use a separate install root and pass its
actual `-RehearsalRef` and `-RehearsalCommit` to `Stage`. An existing staged
version is never overwritten.

## Rehearse or release

**For the 1.9 milestone (`v2.0.0-rc.N`) and `v2.0.0` only**, follow the
[qualification and held publication procedure](qualification/RELEASE.md)
before tagging. Stable publication intentionally stops for evidence on the
signed workflow artifact. Resume **Publish verified release only**; the
general rebuild advice below does not apply to a qualified hold. A successful
public download comparison is required to finish GA qualification.

CI packages and smoke-tests the Linux and web archives on pushes and pull
requests, and the Windows ZIP on pull-request merge results and pushes to
`main`. An authorized maintainer can rehearse the full signing pipeline
without a release tag: push a branch under `ci/release-rehearsal/`, or
manually run **Release** after the
workflow is on `main`. The run uploads a `verified-` artifact containing the
archives, checksum file and Cosign bundles. Verify an asset as above, passing
the rehearsal ref (`refs/heads/...`) and the triggering commit instead of a tag.
GitHub and Cosign use public Sigstore for these public-repository runs.

For a release, create an annotated `vMAJOR.MINOR.PATCH` or
`vMAJOR.MINOR.PATCH-rc.N` tag matching the Cargo workspace version and pointing
to a commit on `main`. For the 1.9 qualification milestone, use a version such
as `2.0.0-rc.1` and tag `v2.0.0-rc.1`; the suffix is part of the archive names
and exact signing identity. Use the tag annotation for the Vellum release
notes. Push the tag only after qualifying that commit.
A tag push invokes **Release**: Linux and Windows jobs package and test the deliverables,
a separate job attests, signs and verifies the exact assets, and a final job
verifies the downloaded assets again before publishing them. Release
candidates and `0.x` versions are marked as prereleases and never become
the latest stable release. Use an unsuffixed version for stable GA after
candidate qualification.
Branch runs and manual dispatches do not publish. If a check fails, resolve it
before retrying the run; there is no unsigned release path. Unsigned workflow
artifacts expire after one day and verified workflow artifacts after seven,
while GitHub allows reruns for up to 30 days. If a required artifact expired,
rerun **all jobs** so the workflow rebuilds and signs fresh artifacts;
rerunning failed jobs alone can reuse expired artifact IDs.

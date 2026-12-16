# Release qualification audit · revision 2

Procedure updated 2026-12-15. Use with the [qualification matrix](../QUALIFICATION.md)
and [fixture definitions](FIXTURES.md).

## Before the run

1. Freeze the candidate commit, matrix/fixture revisions, editions, workflows,
   profiles and required variants. Identify the owner and evidence location for
   each case before starting. An unstated environment is not a supported
   profile. For staged releases distinguish preview identity, tag identity,
   and the exact public consumer intake.
2. Write the UTC audit date, source commit, release tag/ref, signing workflow
   identity, artifact tuple (name, SHA-256, platform), and OCI digests if used.
   On a clean consumer machine independently verify GitHub Attestations and
   Cosign per the [release verification guide](../RELEASING.md); demonstrate
   rejection of a wrong identity and altered bytes. Test only the verified
   copy. For hosted promotion use the same signed digest in each environment.
3. Record OS version/edition, CPU, drivers, browser/graphics/device versions,
   test topology, fixture hashes, and the relevant policy/limits. Use fresh
   install prefixes and browser profiles; package fixture paths with spaces
   on Windows. Record the exact Windows client OS build separately from
   Windows Server or cross-compile CI. Avoid user profiles, real printers
   and cloud resources unless the particular lane was approved.

## Execute and record

Keep feature checks, artifact/installation checks, native UI operation,
capture receipts, real hardware/physical evidence, cloud acceptance and
recoverability in separate cells. For each run record:

```text
case + fixture revision:
UTC date and owner:
release ref, commit, artifact hash:
profile and input hashes:
steps or runnable entry point:
expected result and qualification boundary:
observed result (pass / fail / not run):
evidence file or stable reference:
follow-up or explicit scope ruling:
```

For 1.1, invoke the cross-platform reference check after verification and
extraction, with Python 3 and no service account:

```powershell
py -3 scripts/check-carton-artifact.py --cli 'C:\test slot\vellum.exe' `
  --examples 'C:\test slot\examples' --version 1.1.0
```

```bash
python3 scripts/check-carton-artifact.py --cli /absolute/path/to/vellum \
  --examples /absolute/path/to/examples --version 1.1.0
```

Substitute the actual release version. The check covers `F01` CLI in a new
temporary directory. It does not download, sign, install, start a studio or
open a printer connection. Run the normal installed desktop and browser entry
points separately and retain readable screenshots from the real applications.
Keep file-level web equivalence receipts if reusing an identical runtime
qualification. For older file compatibility, run the
[install and rollback procedure](../PILOT.md#verify-an-upgrade-and-rollback)
against genuine artifacts and fixture files for the named versions.

For connected work, run local fault cases before disposable Azure, staged
recovery and an approved site/hardware pilot. Every service PR must pass
`13-LOCAL` against disposable, digest-pinned Floci and real PostgreSQL through
the actual SDK and HTTP role paths. Use the [combined local gate](#label-review).
Record a failed or unavailable dependency as missing/partial, never as a pass.
A completion receipt needs both success and denial/fault outcomes where named:
authorization, repeated submission, rollback and restore, and operator
reconciliation of ambiguous handoffs. Store sensitive staging/hardware evidence
in the approved private evidence location; publish only sanitized inputs,
precise profile boundaries and evidence references. Nothing in this procedure
authorizes expense, deployment, site enrollment or physical device use.

## Label review

**Protocol v1, not a receipt.** For the existing matrix profiles below, freeze
the [engine inputs and projections](../crates/label-review/fixtures/),
[adapter inputs and suite](../integrations/fixtures/label-review/), F03 font,
OpenAPI document, engine build, target format and DPI. Include their hashes in
the private input manifest. Record `vellum.verification.v1` and
`vellum.translation.v1` independently of template and package versions. Keep
reports, images, evidence and digests private; publish sanitized outcomes only.
A completed HTTP request, a passing suite and release approval are different
results. A review grants no publication, job or print rights.

### Reproduce the software checks

- [CI](../.github/workflows/ci.yml) runs the locked workspace tests (engine,
  renderer and CLI), checks the contract-only SDK, and runs the separate
  `integrations` test targets `label_review` and `wrapped_thermal`. Build the
  `review_sdk` and `wrapped_thermal` examples as in CI. From the repository
  root, use Python 3.12+ with the service pin `jsonschema==4.26.0`:

  ```bash
  python3 -B qualification/check-label-review.py target/debug/vellum \
    integrations/target/debug/examples/review_sdk \
    integrations/target/debug/examples/wrapped_thermal
  ```

  The [example check](check-label-review.py) replays CLI reports to the SDK
  over loopback. It compares the complete normalized requests and reports for
  both translated layouts and validates the actual bodies against each POST's
  request and `200` schemas in [OpenAPI](../service/openapi.json). It uses the
  service checker's validator without fetching the OAI schema or starting the
  service. Require `LABEL_REVIEW_EXAMPLES_OK` and exit zero.
- [Service CI](../.github/workflows/service-ci.yml) runs
  `python3 service/scripts/check-openapi.py` with the pinned OAI schema and
  `jsonschema` version. Require `OPENAPI_REVIEW_OK` and
  `OPENAPI_VALIDATION_OK 3.1.1` with the Axum listener, scope, wire and negative
  controls. On Linux x64 with Docker, run
  `bash service/scripts/test-local.sh --review` from the root. Require
  `administration::tests::enterprise_administration_over_http` to pass, exactly
  one `LABEL_REVIEW_HTTP_OK` and one `LABEL_REVIEW_SDK_API_OK`, **and** success
  of the full standard service run. The signed-token PostgreSQL upgrade and
  the clean PostgreSQL/Floci service fixture are separate. In the latter, the
  [joined check](../service/tests/carton/review_sdk.rs) must compare the locked
  `review_sdk` example, authorized direct HTTP and local engine reports for
  identical inline badge requests: inspect, preview, mixed verification (exit 2)
  and passing verification (exit 0). Require a denied inline SDK inspection
  with the reviewer-only grant (`403`, exit 1, no report).
- [CI](../.github/workflows/ci.yml) compares **executions** of the release CLI
  and the [same core on the Studio target](../crates/label-review/examples/review_parity.rs).
  From the root with CI's Rust toolchain, `wasm32-unknown-unknown` target and
  Node installed, use the same target directory for both native builds:

  ```bash
  out=${CARGO_TARGET_DIR:-target}
  cargo build --locked --release -p cli --target-dir "$out"
  cargo build --locked --release --manifest-path integrations/Cargo.toml \
    --target-dir "$out" --example wrapped_thermal
  node qualification/check-label-review-wasm.mjs "$out/release/vellum" \
    "$out/release/examples/wrapped_thermal"
  ```

  The [driver](check-label-review-wasm.mjs) checks the frozen projections,
  including linked-font refusal, and runs all three operations on both real
  adapter outputs with the same ticket suite. It embeds the fresh requests and
  native reports in a qualification-only WASM executable. Node/V8 invokes its
  entry point; require byte-identical complete reports, including identities,
  ordered diagnostics, verdicts, checks, row evidence, PNG payloads and target
  receipts. Record the runtime versions and report count. Require exit zero
  and `LABEL_REVIEW_WASM_OK`. This checks engine parity, not browser UI or
  hardware. A build, loopback replay, filtered or empty run cannot substitute
  for either execution gate.

### Required observations by fixture

- **F01 / `11-WCLI`, `11-LB`, `13-LOCAL`:** Preserve the [544-byte carton
  and exact SHA-256](FIXTURES.md#f01--exact-reference-carton-and-prior-artifacts),
  bad-data refusal, same-key replay and lost-acknowledgement cases. Independently
  decode sample symbols; encoder input, preview appearance and thermal output
  bytes are not scan or physical visibility evidence.
- **F04 / `12-DATA`, `15-INPUT`:** Inspect the badge, validate the Unicode PNG
  and verify the mixed suite: pass, missing, invalid, pass; aggregate fail.
  Include long and mixed records, zero, false, defaults, condition-only and
  wrong-row negatives. Check exit 0 for success, 2 for blocked/fail/inconclusive,
  1 for invocation errors. Unsupported evidence cannot pass.
- **F05 / `12-MIG`:** Keep original, mapping, thermal stream, normalized design
  and target hashes distinct. Exercise strict import, stock conflicts, opaque
  artwork, clipping and raster fallback. With the same `ticket.suite.json`,
  both translated layouts render. Disabled details fail both rows despite
  literal “Seat B7”; enabled details pass on their own source and output rows.
  Reject a changed document with its old digest. Replay preview for each case.
- **F06 / `13-LOCAL`, `13-JOB`:** Test malformed JSON, media type, size, unknown
  references and aggregate limits without partial results. Race access changes
  and saturation; check `429` with `Retry-After`, cancellation and deadline
  `503`. Compare jobs, attempts, lookups, counters, audit, blobs and outbox
  before and after review. Require no writes or dispatch, `no-store` and logs
  free of records, images and tokens. Retest normal publishing and replay.
- **F09 / `16-IDENTITY`, `16-LIFECYCLE`:** Require human `Labels.Analyze` plus
  tenant `analyze` for inline data; for stored versions require `Releases.Review`
  plus the controlled label's reviewer grant. Check fresh authorization after
  revocation, cross-tenant and wrong-role denial, app-only and agent refusal,
  and no review routes on the agent listener. Bind in-review, published or
  history-enabled retained versions to their immutable revision and whole
  package digest. Deny ineligible versions; an authorized stale pin is `409`,
  never a switch to the latest publication.

### F09 rollout and recovery evidence

Follow [service maintenance](../service/README.md#service-processes) and the
[protected rollout procedure](../infra/README.md#signed-rollout-and-rollback)
for `16-FLEET` and `16-RESTORE`. Record approvals, signed service and operations
digests, source, target, revision names and epoch. Do not open client traffic
until all serving revisions support the contract and grant revocation.

1. **History change:** Close claims, pause work and reconcile journals, attempts
   and outbox. Drain and isolate all previous API, agent and worker writers,
   including restart and storage access; prove no sessions remain. Zero traffic
   or a closed print fence alone is insufficient. On the app-free target verify
   exact successful SQLx versions and checksums (LF), then migrate through 0011.
   Compare memberships before and after: no automatic `analyze` grants.
2. **Admission:** Reapply and verify the matching database and print-fence
   grants. Require a fresh successful `vellum-service check-compatibility` for
   each API, agent and worker role against that target and signed image. Retain
   the `vellum.db-compat.v1` history hash per execution. Missing, dirty or
   mismatched history in either direction blocks admission. Keep claims closed
   on a fresh epoch and verify allow, deny, revocation and replay results.
3. **Rollback:** Overlap only on identical history. Recheck incumbent and
   proposed roles before and after the mandatory migration. Canary and route
   back only with verified same-schema images and a recorded, previously
   promoted stable revision. A traffic switch cannot roll back workers or
   agents. Fence and drain those separately with a new epoch. Never remove
   0011 or restart a 0010 writer; stay isolated and repair forward if no
   compatible fallback exists. Printing requires separate approval and journal
   reconciliation under the matching epoch.

Local results cannot qualify live Entra, managed Azure, restore, hardware or
site operation. Require separate approved F09 cloud and F08 device evidence;
leave unavailable profiles unqualified.

## Candidate and stable

At 1.9 freeze the audit snapshot, cases and evidence. A change in artifact,
fixtures, environment or behavior invalidates the affected results unless the
tested bytes/path are proved identical. For 2.0 stable repeat the release
consumer intake and affected cases across the frozen cells. All mandatory
cells must qualify; keep missing support visible and resolve it or explicitly
change scope before release. Retain dated artifact manifests, signing proofs,
logs, date/profile, actual native/browser screenshots and real cloud/physical
evidence. Store copies at their designated retention location and confirm
readback before removing disposable working copies.

## 1.0 evidence baseline

2026-12-10 · [Public v1.0.0](https://github.com/DeandreT/vellum/releases/tag/v1.0.0)
at `9c6d6c04162a4c30d8b4d88c46ba7f8340afd651` and
[tag workflow](https://github.com/DeandreT/vellum/actions/runs/48677083223).
The six anonymous downloads matched published digests. Independent consumer
acceptance verified both signing systems against the exact tag/commit,
rejected tampered assets and wrong identities, and reproduced `F01` locally.
The actual released Linux GPUI rendered the carton and reopened the earlier
bin on Arch X11/Mesa software Vulkan. The public web runtime matched the
previously qualified Chromium 158 and Firefox 161 preview bytes. The published
installation guide was separately exercised with actual 1.0.0 and 0.9.0 tag
identities, switching the native and web releases together. See the
[1.0 profile boundary](../PILOT.md#tested-release-environments) and
[native/web release-preparation evidence](https://github.com/DeandreT/vellum/pull/4).
This establishes no native Windows client, physical printer/RFID, connected
service, or 2.0 qualification.

## Landed evidence · 2026-12-11

### Windows Server artifact rehearsal

[PR #5](https://github.com/DeandreT/vellum/pull/5) landed at
`c183d84c474ce506956a22886eee6d2fec57a0b7`. The
[Server 2025 Windows x64 MSVC ZIP job](https://github.com/DeandreT/vellum/actions/runs/48850984953)
ran the extracted CLI and captured the
[actual studio window](https://github.com/user-attachments/assets/2302c571-affc-4031-892b-40e3e550cf66).
The [nonpublishing signed rehearsal](https://github.com/DeandreT/vellum/actions/runs/48851188001)
verified GitHub provenance and Cosign against its exact ref and source tree;
the Windows ZIP reproduced the exact 544-byte carton. Signed Linux and web
rehearsal archives also passed the consumer checks. This is not a public Windows
release, clean Windows 11 run, or two-version Windows upgrade/rollback.

### Editable migration CLI

[PR #8](https://github.com/DeandreT/vellum/pull/8) landed at
`88f05ca66c5f20458b9870478f651bf071ca319d`. An independent decoder read
`00001234` and `00005678` from the reviewed Linux CLI's renders at 203 and
300 dpi. The CLI kept the original and reopened the prior carton package
with exact reference ZPL. It refused to write on missing live counter
mapping or on explicit barcode overflow in physical or dot-rounded
geometry. Fitting explicit and legacy auto-sized barcodes rendered as
SVG, PDF and PNG.

[PR #72](https://github.com/DeandreT/vellum/pull/72) landed at
`c91b2df20ef663223f0c1d0317823491109e7109`. Its joined CLI check reproduced
identical raster output after relocating an explicitly mapped SVG package.
Direct and indirect PDF image types follow the same policy: supported
1-bit artwork is placed and unsupported required artwork refuses before
writing. Neither receipt establishes studio operation, other asset or font
profiles, live counter continuation, or paper output.

### Synthetic print station fixtures

[PR #69](https://github.com/DeandreT/vellum/pull/69) landed at
`d1936df932f1cf2289a7595353ffe99f9602a17a`. The
[station fixtures](../examples/print-qualification/README.md) cover 203/300/600
dpi reference renders and synthetic SSCC-96 target, adjacent and interrupted
cases. Reference ZPL preserved all three expected identifiers; the readback
procedure pairs each printed item to its own tag. No printer, scanner, CUPS
daemon or RFID reader was qualified.

[PR #88](https://github.com/DeandreT/vellum/pull/88) landed at
`ba95e105a98a9b04817837ae833e23d94499e469`. Its offline CLI prepared all
three SSCC-96 expectations and kept the reference carton bytes unchanged.
The match receipt identifies the observations as synthetic; adjacent and
interrupted readback stayed quarantined without authorizing another encode.
The linked capture journal remained unchanged.

### Synthetic WMS client

[PR #7](https://github.com/DeandreT/vellum/pull/7) landed at
`a5957d6688a602ccfd87272781f40b3a03bc3118`. Its Linux client and
[loopback contract fixture](../integrations/tests/wms_contract.py) exercise
mixed valid and invalid rows, exact leading zeros, admission of genuine
records only, and stable job keys across retry and a lost response. This
does not qualify the hosted API, service-to-agent job, live WMS, or hardware.

### Controlled-release policy

[PR #32](https://github.com/DeandreT/vellum/pull/32) landed at
`c30aae02c1d280b2624919290bd251dc20f6a11f`. The
[library fixture](../crates/release-policy/tests/carton.rs) checks segregated
release decisions, exact retained package comparison, publication lifecycle
rules, and selecting historical records by their original identity. This
does not qualify hosted approval or external identity enforcement.

### Linux managed agent

[PR #14](https://github.com/DeandreT/vellum/pull/14) landed at
`1a4dab9cdee52455a4eb8254c9d0e93da7bd577c`, identical to the joined tree
tested with the Linux CLI and spooler. The
[loopback fixture](../scripts/check-managed-print.py) reproduced the exact
carton, preserved claim/receipt identity across lost responses, denied
corrupt payloads and bounded a slow handoff. An interrupted handoff stayed
uncertain without a second printer connection. The joined tests also
covered the migrated CLI entry points and the printing guide's packaging
contract. This is not the combined service stack, Windows runtime, a live
CUPS backend, or physical output.

### Windows installation helper

[PR #75](https://github.com/DeandreT/vellum/pull/75) landed at
`1b6278d7557e2898c74d58e6d7d51ef612400156`. PowerShell on Linux verified the
actual signed Windows rehearsal ZIP before staging, preserved retained
data, and denied tampered input and unavailable rollback. This does not
establish Windows execution or upgrade/rollback between two released
Windows versions.

### Synthetic production sources

[PR #74](https://github.com/DeandreT/vellum/pull/74) landed at
`2071b1a7173c8eba93898ffb21b88ba418f79f2f`. The [integration fixture](../integrations/tests/wms_contract.py)
exercises read-only parameterized SQLite joins and local mapped jobs.
JSON Lines rejects unsupported shapes, out-of-range integer tokens and
nonfinite decimal tokens without submitting those records. Later genuine
records, both signed integer boundaries and finite decimals are accepted.
The SQLite client refuses a query containing an embedded NUL before SQLite
opens the database. This covers synthetic adapters only, not real ERP/WMS/MES
connections, production drivers or the combined service path.

[PR #79](https://github.com/DeandreT/vellum/pull/79) landed at
`b293e4bca132e5626fe8d438347d3d9e63cc3530`. The local HTTP CSV fixture
retained a complete bounded snapshot before admission, refused incomplete
responses and redirects, and replayed the retained records without a
refetch. [PR #82](https://github.com/DeandreT/vellum/pull/82) landed at
`c2876255952b2c95e4b33b00825edff82b4a6f18`. The typed TSV and flat XML
fixture preserved text IDs, dates, Unicode and meaningful whitespace inside
fields while rejecting malformed or conflicting records. JSON Lines is a
separate input path from an ordinary JSON document.

### Local carton service

[PR #13](https://github.com/DeandreT/vellum/pull/13) landed at
`41df0859c8fa3f33db0da4cbb6788a4bdba0c49a`. The
[joined service fixture](../service/tests/carton.rs) used disposable PostgreSQL
and storage emulation. It checked SDK conflicts, exact carton bytes, durable
attempts and receipts, and no regrant of unsafe restored jobs. The synthetic
WMS CLI admitted two valid rows, returned the same job IDs on replay,
rejected the two invalid rows individually, and reported the reference
544-byte digest through job status. This covers the local service and WMS
paths; the full browser/agent workflow, broader recovery and live Azure
remain separate.

### Software thermal profiles

[PR #90](https://github.com/DeandreT/vellum/pull/90) landed at
`774a27c481f084f3c202ca8333fa6d82f795948b`. The
[thermal fixture](../scripts/check-thermal-profiles.py) captured explicit
native and raster payloads for ZPL, EPL, TSPL and CPCL. It verified
normalized raster equality, ZPL font/graphic/form download and variable
recall bytes, and refusal for missing or changed assets and unsupported
glyphs. A valid TrueType subset lacking printable ASCII was refused before
writing a download.

[PR #93](https://github.com/DeandreT/vellum/pull/93) landed at
`cf65bd085fcf1cdfb775caec0e2f3f5ed1d19352`. The
[media fixture](../crates/cli/tests/thermal_media.rs) compared compiled
payloads with file capture for gap/tear-off, continuous/cutter, mark/peel
and gap/rewind at 203/300/600 dpi. With no media request, `F01` stayed
exact. These commands and coordinates do not establish physical sensor
behavior, registration, finishing, stock compatibility or grade.

## Evidence · 2026-12-14

### Windows 11 client qualification

Tested on a clean interactive **Microsoft Windows 11 Pro 10.0.26300 x64**
client (`AMD Radeon 780M Graphics`, driver `32.0.31044.1004`, isolated user
directories and `APPDATA` profiles, paths with spaces):

- **Signed rehearsal ZIP** ([run 48851188001](https://github.com/DeandreT/vellum/actions/runs/48851188001),
  commit `c183d84c474ce506956a22886eee6d2fec57a0b7`; `vellum.exe`
  `188eac9cf4157cddcc0d34b427abc4d21cf53333216c3f7182574a9118e919c3`,
  `vellum-desktop.exe`
  `85fc18ad4297026ac8138792e14a825801bcac9102eabdf07ee06eb4e780d247`):
  independently verified SHA-256, GitHub Attestation, and Cosign against the
  exact workflow/ref/commit; wrong commit/identity and tampered ZIP bytes
  failed closed. `scripts/install-windows.ps1` passed clean install in a path
  with spaces, tamper refusal, unstaged rollback refusal, and damaged-executable
  refusal. `scripts/check-carton-artifact.py` passed (`--version 1.0.0`, exact
  544-byte `F01` ZPL `c1a4c094...`, bad/missing SSCC and overwrite refused),
  and genuine `v0.9.0`/`v1.0.0` carton and bin files reopened unchanged.
- **`main` CI ZIP** ([run 49117397978](https://github.com/DeandreT/vellum/actions/runs/49117397978),
  commit `9880bdfe1cae5ade9b37f585e74880af6b116fc3`; `vellum.exe`
  `0c25aa97c068ffacc07d25e4cb2699e6c4c1ded4ab00edd32671a6f02f1c6a5a`,
  `vellum-desktop.exe`
  `f10f758d8bb35340b101b22c319949172a6d956833ce8ba5cba22997445c3db3`):
  passed `scripts/check-carton-artifact.py` and genuine `v0.9.0`/`v1.0.0`
  reopen in a path with spaces. Packaged GPUI launched native `1390 × 910`
  windows for both `11-WUI` and `12-BLANK`:
  - `11-WUI` (`F01`): exported the exact 544-byte `F01` ZPL (`c1a4c094...`)
    directly from Studio; edited `destination` (`RNO DC-09`, revision
    `a3ba5d5fc96a4e`) and genuine `v1.0.0` `bin.vpack` (`location =
    B14-C08-L02`, revision `66518d2a6b24b2`), exported `.vpack`/`.vellum`,
    and cold-reopened the exported packages plus genuine `v0.9.0`/`v1.0.0`
    `bin.vpack` (`7b5d3ce2bd9da8`) with identical physical placement (all 12
    carton and 3 bin element bounds preserved) and readable window captures.
  - `12-BLANK` (`F02`): created a `4 × 2 in` (`101.6 × 50.8 mm`) blank label
    in packaged GPUI with `title` (`5, 3, 60, 6`), bound `item-text`
    (`5, 11, 50, 6`), Code 128 `item-barcode` (`8, 19, 85, 18`, module
    `0.375 mm`), `rule` (`5, 40, 91.6, 0.5`), and `frame` (`5, 43, 24, 5`)
    clear of the barcode quiet zone; previewed `000042` and preview-only
    `000107` from `qualification/fixtures/item-records.json` without mutating
    saved defaults (revision `1560029c64a70a`); exported `.vellum`, `.vpack`,
    and `812 × 406` 203-dpi PNGs; cold-reopened both `.vellum` and `.vpack` in
    GPUI with identical coordinates and byte-identical PNGs across Studio and
    CLI (`000042`: `4c34c7ef...`, `000107`: `7a006f3a...`); independently
    decoded both Code 128 strings with leading zeros intact; `F01` remained
    byte-exact.

This does not establish public tagged Windows release acceptance (`11-WPKG`)
or two-version Windows upgrade/rollback (`11-WUP`), which still require a
public signed Windows release and a second verified Windows version.

### Windows 11 prepared-journal durability

On **Microsoft Windows 11 Pro 10.0.26300 x64** (native NTFS), enabled the
preallocated prepared-journal profile for Windows CLI managed print and
connected site-agent commands while continuing to fail closed on ordinary
non-prepared journals and `capture_file` routes before modifying files.
Verified:

- `cargo test -p cli --bin vellum managed::journal::restart::prepared_restart -- --ignored --test-threads=1`
  (2/2 passed: crash across `start`/`tag`/`capture`/`outcome`, `503→204`
  replay, corrupt digest and torn/mismatched/truncated ledger refusal).
- `scripts/check-managed-print.py <vellum.exe> --prepared` (passed: exact
  544-byte carton replay, corrupt payload digest refusal, interrupted loopback
  TCP handoff without a second connection, bounded slow handoff, and
  prepared-storage recovery).
- `scripts/check-thermal-profiles.py <vellum.exe>` (passed: native/raster
  ZPL/EPL/TSPL/CPCL, exact `F01`, and resident asset provisioning/managed
  prepared-ledger recall captures).

This covers Windows NTFS journal and loopback/prepared-ledger recovery only;
live Windows RAW/GDI spooler queues (`14-RAW`/`14-GDI`), installed service
deployment, and physical reconciliation remain separate.

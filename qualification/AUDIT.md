# Release qualification audit · revision 1

Procedure established 2026-12-11. Use with the [qualification matrix](../QUALIFICATION.md)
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
recovery and an approved site/hardware pilot. Once the service lane exists,
every service PR must pass `13-LOCAL` against disposable, digest-pinned Floci
and real PostgreSQL through the actual SDK and HTTP role paths. Use
`service/scripts/test-local.sh` once it lands. Record a failed or unavailable
dependency as missing/partial, never as a pass. A completion receipt needs
both success and denial/fault outcomes where named: authorization, repeated
submission, rollback and restore, and operator reconciliation of ambiguous
handoffs. Store sensitive staging/hardware evidence in the approved private
evidence location; publish only sanitized inputs, precise profile boundaries
and evidence references. Nothing in this procedure authorizes expense,
deployment, site enrollment or physical device use.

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

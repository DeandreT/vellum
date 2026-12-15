# 1.9 freeze and 2.0 release decision

**Unqualified.** The current [matrix](../QUALIFICATION.md) records partial,
missing and historical results. No release inventory or successful 2.0
receipt ships with this procedure. Issue closure, staging, a source diff,
an emulator and a successful signature check do not qualify a profile.
No step grants authorization to sign, publish, spend, deploy, or use a site.

Use Python 3.11+, Git, `gh` and the [approved verification tools](../RELEASING.md)
in a clean checkout of the exact proposed source. Write files outside it.
The public decision record contains sanitized references only. Keep real
evidence privately per [AUDIT.md](AUDIT.md); reviewers must read it back,
verify its hash, identity, scope, outcome and attribution before approval.
The tool checks completeness and binding; it cannot inspect private evidence
or establish a person's authority from a name. Protect main, release tags
and repository variable administration for release maintainers. Do not accept
a PR artifact, user-supplied callback, or a successful checklist as evidence.

## Inventory before choosing a candidate

From a clean checkout, run `python3 -B scripts/qualify-release.py inventory`
and redirect stdout to a private file outside the checkout. This offline
view needs no release version, tag or hosted access. It emits no decision
pin. `source` and `revisions` identify the snapshot; `profiles` is the same
minimum family expansion and blank profile shape used by `template`.

For each `case/family` key, look up `cases[case]` and the indicated line in
`QUALIFICATION.md` at `source`. Follow its evidence links and compare the
actual artifact identity, edition, environment, inputs and tested behavior
with that specific family. `row_evidence_only` is context, never a result
inherited by all variants. Keep historical matches scoped to their original
version. A rehearsal, different provider or software capture does not cover
a public archive, another driver or a physical device. Reconcile newer issue
receipts separately; an empty evidence field means no destination is assigned.

Use the profile section to draft the appendix below. Leave unresolved
families visible, including external dependencies. Once a source is chosen,
regenerate `template`, reconcile revisions and transfer only reviewed profile
definitions. Never submit the inventory as a freeze or execution receipt.

## Freeze before the candidate tag

```bash
q=scripts/qualify-release.py
rc=v2.0.0-rc.1
python3 "$q" template "$rc" > ../plan.json
# Complete and review the plan, including the approved profile appendix.
python3 "$q" freeze "$rc" --document ../plan.json > ../freeze.json
```

[`variants.txt`](variants.txt) expands every matrix case into minimum families.
For **each** family replace `default` with one or more unique, concrete
profile IDs from the approved appendix. Split, for example, each supported
Windows client build, Linux graphics stack, browser version, deployment,
connector/provider, industrial input, device-stock-route and prior-version
transition. Repeat a profile under each applicable family. Use the complete
criterion, including negative outcomes; a switch, screenshot or synthetic
driver alone is insufficient. The release owner reconciles the appendix
against the expanded inventory before approving the freeze. There is no
skip or exclusion field. A scope change requires explicit approval, a reviewed
matrix, fixture and policy update and a new freeze/candidate.

For `13-FORM`, freeze a `studio-form-author` cell for each supported Windows
and Linux Studio build and each Chromium and Firefox profile. Start from a
typed label with artwork and fonts. In Studio create and title the form,
pick a variable, rebind it, edit field labels, reorder and remove fields,
then remove the whole form. Exercise undo and redo and verify an invalid
binding leaves the draft intact. Restore the edited form, save the editable
label and export its package. Reopen both independently and compare the
title, field order, labels, typed bindings, artwork and fonts with the
approved draft. Confirm authoring grants no operator permissions. Retain
screens and comparisons for each candidate and stable execution. Operating
a form or preserving its JSON does not demonstrate authoring. Qualify
versioning and diff separately under `16-LIFECYCLE`; neither replaces the
other. These requirements are not evidence of current support.

Each profile fixes owner, edition, workflow, named environment, expected
boundary, SHA-256 of the input manifest and tested-path specification, and
an HTTPS evidence directory. The appendix must include the F08 device,
calibration, threshold and route mappings, F09 service topology, installed
upgrade sources and edition/workflow combinations. Commit the approved
revisions before generating the plan. The inventory binds their Git objects,
candidate commit, tag, signing identity and all three planned archive names.
Windows includes the MSVC client, integration executable and first-party
OLE DB bridge; provider software is deployment-owned.

Use this receipt shape for `prerequisites`, `appendix`, each OCI `verification`,
each `run`, any `comparison`, and final `approval` (placeholders, not data):

```json
{"owner":"<account>","utc":"<YYYY-MM-DDTHH:MM:SSZ>","reference":"https://<retained-location>/<record>","sha256":"<64 lowercase hex>","result":"<observed outcome>"}
```

Only `pass` qualifies. Record prerequisite readiness, owner acceptance and
the approved scope **before** `frozen_at` (same UTC format). For each of
`vellum-service` and `vellum-operations` supply `registry`, `digest`
(`sha256:…`), `source` (full main commit), and the separate dual-verification
receipt from `infra/azure-target.sh` for that exact ACR subject and
`azure-image.yml@refs/heads/main`. Both images must use one registry and
source commit. Use the same digests throughout promotion.
The archive workflow does not authenticate to Azure or replace that check.

For each completed freeze or decision the command prints the canonical
`Qualification-SHA256` to stderr. Have maintainers review and land the
sanitized output as `release-evidence/<digest>.json` on main in a separate
review, without moving the chosen source. Keep those records immutable.
Put exactly one `Qualification-SHA256: <digest>` line in the authorized
annotated candidate tag message, pointing to the **freeze**. The release
workflow checks that commitment before packaging and publishing. Only then
can public signed prerelease bytes supply actual candidate evidence.

## Candidate closure and stable hold

```bash
python3 "$q" prepare "$rc" > ../candidate.json
# Execute every cell on the verified public artifacts; fill runs and approval.
python3 "$q" evaluate "$rc" --document ../candidate.json > ../closure.json
```

`prepare` and `evaluate` independently fetch the public release and check
all four subjects with GitHub Attestations and Cosign, all eight files,
the exact manifest and shipped components. Use the same verified downloads
for execution (retain a separate verified copy per RELEASING.md). Record the
generated cell `binding` in its evidence. It covers case/profile, freeze,
source, intake, files and digests. Use a unique receipt URL below its frozen
directory. Each cell and stage needs its own retained record: reusing a
candidate URL or file digest with a new timestamp fails, including for
the new equivalence finding and comparison. Resolve all failures, retain the original outcomes, and record
the reviewed decision after the runs. `20-SCOPE` is the independent matrix
reconciliation, not an assertion of future publication.

Land the reviewed **closure** by digest as above. Use that digest in the
stable annotated tag trailer. The stable source must descend from the
candidate with unchanged frozen revisions. The workflow rechecks actual RC
downloads and closure before signing. Leave `QUALIFIED_STABLE_SHA256` unset:
the publication job must stop after signing. Record the run, exact immutable
`verified-` artifact ID, its creation time and source. Download it by ID to
an empty private directory (`$held`), with no rebuild or signing. From the
stable checkout:

```bash
python3 "$q" prepare v2.0.0 --directory "$held" --artifact-id "$id" > ../stable.json
# Execute stable cases against the verified held copy; review and approve.
python3 "$q" evaluate v2.0.0 --directory "$held" --artifact-id "$id" \
  --document ../stable.json > ../qualified.json
```

Default `equivalence: null` means an actual new run. Only `11-LB` browser
regression allows equivalence: provide `candidate_binding`, `path_sha256`
and a separate `comparison` receipt proving unchanged tested path, profile,
inputs and behavior. A new attributable `run` must record that finding.
All web file names and bytes must match. Rerun everything else, including
installed clients, rollback, denial, cloud, physical and supply checks.
Stable supply here tests signed **held** bytes; public intake comes later.

Land the approved stable decision by digest. An authorized administrator
sets the repository variable `QUALIFIED_STABLE_SHA256` to that reviewed
digest. Rerun **only the failed publish job and its dependents** within the
30-day retention/rerun window. It uses the original signing job's artifact
ID, checks the approval against those exact bytes and re-verifies before
upload. If expired, changed or unavailable, stop; a fresh artifact requires
new qualification. Never reassign a release tag or reuse an old decision.

The independent `consume` job uses the approval pin from publication, not
the workflow artifact. It downloads public GA assets afresh and repeats
both verification paths and the byte comparison. Retain its JSON and logs.
Repeat from a clean consumer checkout with the same approved pin exported:

```bash
python3 "$q" consume v2.0.0 > ../consumption.json
```

A mismatch leaves GA unqualified; escalate rather than replacing assets.
For offline development run `python3 -B scripts/test-qualify-release.py`.
Its synthetic cases stub remote trust and never count toward the matrix.

# Vellum service

The first service profile publishes an immutable revision and submits one
4 × 6-inch carton label per job as 203 dpi ZPL. It uses the workspace renderer
and accepts existing `.vpack` files. The local studio and CLI still work
independently. Only an outbound, enrolled site agent can receive a job payload.
The separate label review API can inspect, preview or verify a design without
creating a job or involving an agent.

## Run the disposable qualification fixture

From the repository root, with Rust and Docker on Linux x64:

```sh
bash service/scripts/test-local.sh -j 2
```

The runner starts pinned PostgreSQL and Floci Azure 0.18.0 containers on random
loopback ports; it removes only those containers and their anonymous volumes.
The test uses the real service executable over HTTP and both Azure Storage SDK
clients. It uses the existing `examples/carton-4x6.vellum` and
`examples/carton-data.json`: 544 bytes of ZPL with SHA-256
`c1a4c094c537d80ac46ba6624a174f3c8d501fe665a63eafcd2ea8a6411f7ed2`.
The harness verifies immutability, duplicate submissions and deliveries, tenant
and agent isolation, service restart, receipt replay, and held and uncertain
output. Its client writes to a capture file. Nothing goes to a printer.

Use `bash service/scripts/test-local.sh --review -j 2` for both review gates
(also requires Python 3 to read Cargo's build output). First, the signed
administration fixture exercises the 0010 → 0011 upgrade with existing grants,
separate scopes, revocation and the reviewer lock. Then the runner builds the
locked `integrations` example `review_sdk` and runs the standard carton suite
with PostgreSQL and Floci.

The example calls the running service with an ephemeral Local human bearer
and a tenant `analyze` grant. The fixture compares complete inspect, preview
and verify reports with direct HTTP and the local engine for the same badge
requests, including the PNG, a passing verification and the mixed failing
suite. It also requires a `403` for a reviewer without the inline grant and
checks digest pinning, concurrent requests and unchanged jobs, lookups,
counters, audit, outbox and stored blobs. Require exit zero, a passing
`administration::tests::enterprise_administration_over_http` and exactly one
each of `LABEL_REVIEW_SDK_API_OK` and `LABEL_REVIEW_HTTP_OK`. These are
synthetic service checks, not a response replay, WASM run or cloud deployment.

For the enterprise administration subset, use
`bash service/scripts/test-local.sh --admin-only -j 2`. It reuses the pinned
F09 PostgreSQL image and tenant/site rows without starting Floci. It serves
the real API and agent routes on loopback with ephemeral signed Entra-shaped
tokens and separate runtime database logins. This verifies product enrollment,
permission checks and audit export, including binding/revocation of an
ingress-provided certificate fingerprint. It does not verify live Entra,
Container Apps mTLS, Key Vault or Azure managed identities.

Set `VELLUM_PRODUCTION_FIXTURE=1` on that same runner to exercise the verified
counter cutover, release changes, 20 concurrent production batches, duplicate
and reversed queue deliveries, and the original-value reprint. Optionally set
`VELLUM_COUNTER_HANDOFF_BIN` to a verified `vellum` executable to feed the
fixture through `vellum counter-handoff` before submitting the counter proof.
`VELLUM_BATCH_INTAKE_BIN` runs the production batch submissions and instance
queries through a verified `vellum-integrations` executable.

An optional `VELLUM_FIXTURE_HOOK` executable runs after those assertions.
It receives `VELLUM_FIXTURE_API_URL`, `VELLUM_FIXTURE_OPERATOR_TOKEN`, `VELLUM_FIXTURE_AGENT_TOKEN`,
`VELLUM_FIXTURE_PUBLICATION` (JSON), `VELLUM_FIXTURE_TENANT_ID`,
`VELLUM_FIXTURE_SITE_ID`, and `VELLUM_FIXTURE_PRINTER_ID`. The service and
credentials exist only until that test exits. The hook has 90 seconds. A
standalone worker runs during the hook, so it can exercise the complete job path.

## HTTP API v1

Import [openapi.json](openapi.json) (OpenAPI 3.1.1) into an API client.
Replace the example API and agent origins with their respective listeners.
The `submitJob` example uses the carton data below; substitute a published
revision and authorized route and persist a fresh key before submitting.

Update the document in the same change as a route or wire type. From the
repository root, run `python3 service/scripts/check-openapi.py` with Python
3.12+, `jsonschema==4.26.0` and the service Rust toolchain. It fetches the
[dated OAI schema](https://spec.openapis.org/oas/3.1/schema/2025-09-15)
and checks its SHA-256; use `--standard PATH` for a local copy. It compares
literal Axum routes (including merged routers), required parameters and
security, then validates samples from the service's Rust types and error
responses without a running service or database. Extend the checker for new
router syntax and add representative samples for new operations.

Send `Authorization: Bearer <access_token>` on all `/v1` endpoints. Human
endpoints require the stated Entra delegated scope and a corresponding Vellum
grant. Operators can access jobs only for their assigned sites. A cross-tenant
or inaccessible object is never returned. Application errors have an `error`
code, for example `{"error":"forbidden"}`. Use the endpoint's documented
HTTP status and code. For writes requiring an idempotency key, use the original
key when retrying transient failures.

### Inspect, preview and verify a label

Send one JSON POST to the API or Local listener under `/v1/tenants/{tenant}`.
Use `Content-Type: application/json` and a human bearer. There is no upload,
preflight, site, printer or idempotency key. These routes produce private
reports, not saved order lookups, counter reservations, approvals or jobs.

| Suffix | Operation | Complete synthetic request | Result |
| --- | --- | --- | --- |
| `/label-inspections` | `inspectLabel` | [Badge design](../crates/label-review/fixtures/inspect-badge.json) | Inputs, layers, bindings, stock and diagnostics; a blocked design may still have recoverable structure. |
| `/label-previews` | `previewLabel` | [Badge with Zoë](../crates/label-review/fixtures/preview-badge.json) | One design PNG and target receipt, or `blocked` with diagnostics and no partial image. |
| `/label-verifications` | `verifyLabel` | [Badge suite](../crates/label-review/fixtures/verify-badge.json) | Ordered cases and checks with evidence and an aggregate verdict. No images. |

For a first preview, POST the linked badge request as-is. Expect `200`,
`status: rendered` and a 639 × 280 PNG at the default 203 dpi. Decode standard
padded `preview.bytes_base64` and check the byte count and SHA-256 against
`preview.content_length` and `preview.content_sha256`. For PNG the `output`
receipt covers the same bytes. For `target: {"format":"zpl","dpi":300}`
it covers a separate compilation at that DPI, not the PNG. The service returns
the ZPL receipt, not device commands. The design PNG is not a printer emulation.
Supported targets are `png` and `zpl` at 203, 300 or 600 dpi. Preview defaults
to `{}` data; a supplied target and every verification suite must pin both fields.

Choose one `source`:

- Inline `template`, `package` (verified `.vpack` JSON), [thermal ZPL](../crates/label-review/fixtures/inspect-thermal.json)
  or [translation](../crates/label-review/fixtures/inspect-translation.json)
  (`vellum.translation.v1`) requires `Labels.Analyze` and
  tenant `analyze` membership. Source DPI interprets dots; target DPI is
  independent. Import is strict unless inspection or preview explicitly sets
  `strict: false` to explore approximations.
- A [stored version](../crates/label-review/fixtures/inspect-stored.json) instead
  requires `Releases.Review` and the controlled label's `reviewer` grant. Replace
  the sample `label_id`, `revision_number` and `package_sha256` with the exact
  release reference. Use the digest of the **whole package**, not its manifest's
  inner template digest. Eligible versions are the in-review candidate, current
  publication and retained publications with history enabled. Each request checks
  the grant, eligibility and pin under the shared label lock. It then releases the
  transaction and verifies only the captured immutable bytes. There is no latest
  version fallback. Local human bearers require the same grants without Entra scopes.

A workstation font link contains an identity, not the face bytes. Inline and
translated templates can still be inspected for structure, but such links
block rendering even if unused, approved as substitutes or sent with
`strict: false`. Packages with links are rejected for publication and inline
review (`422`); an unusable retained package fails snapshot verification
(`503`). Review never searches the host's fonts.

A `200` means the review completed, not that the label passed. The badge suite
has two passing cases around a missing and a malformed value; the overall verdict
is `fail`. [Disabled detail](../crates/label-review/fixtures/verify-disabled-seats.json)
can render a heading that says “Seat B7” yet fail both required row checks.
Only `pass` clears verification; a failure takes precedence over `inconclusive`.
Replay a case through preview to investigate. Compare [expected projections](../crates/label-review/fixtures/expected.json)
on matching engine builds and targets. `identity.input_sha256` covers the typed
request including defaults and sorted map keys, not the output artifact. Invalid
case data is retained verbatim for this hash, including duplicate fields. Keep
reports, images, evidence and digests private. Responses use `Cache-Control: no-store`;
review logs record the operation, HTTP status, elapsed time and report size only.

Review failures use sanitized JSON. Fix malformed JSON or tenant IDs (`400`),
body size (`413`), media type (`415`), or contract, suite reference and capacity
errors (`422`) before resubmitting. Check authentication (`401`), grants (`403`),
eligibility (`404`) or reconcile an authorized pin mismatch (`409`). Retry identical
requests with bounded backoff only for transport failures, `429 review_busy`
(respect `Retry-After: 1`) or transient `503 unavailable` including deadline expiry.

Limits per request: 2 MiB of JSON including base64, 16 cases, 64 requirements,
256 original input rows across cases before exclusions or filtering, 2 MiB per
artifact, 8 MiB of encoded response, 16 million pixels per canvas and 32 million
across actual raster passes including fallback and masks. Reused output counts
once. Two reviews can run per process and one per tenant in that process. The
five-second deadline is cooperative: a timed-out or disconnected worker keeps
its slot until it actually stops. No partial report is returned on limit errors.

### Publish

`POST /v1/tenants/{tenant_id}/revisions` (`Revisions.Publish`) takes the
existing JSON `.vpack` object as its body. Its canonical template and manifest
must verify. `201` returns `{"revision_id":"<UUID>","sha256":"<lowercase hex>"}`.
The digest hashes compact serialization of the verified typed `RevisionPackage`
(not just the embedded template). The same package publishes once per tenant
and returns the same result with `200` on replay.

### Submit and inspect

`POST /v1/tenants/{tenant_id}/jobs` (`Jobs.Operate`) requires a UUID v4 or v5
`Idempotency-Key`. The body is:

```json
{
  "revision_id": "50000000-0000-4000-8000-000000000001",
  "site_id": "20000000-0000-4000-8000-000000000001",
  "printer_id": "carton-capture",
  "data": {
    "destination": {"type":"text","value":"RNO DC-04"},
    "order": {"type":"text","value":"SO-482613"},
    "route": {"type":"text","value":"NV12"},
    "sscc": {"type":"text","value":"000123456789012343"},
    "units": {"type":"integer","value":24}
  }
}
```

Use the actual published `revision_id`. Printer IDs are case-sensitive ASCII
letters, digits, `.`, `_` and `-`, from 1 to 64 bytes. The response is
`{"job_id":"<UUID>"}` (`201`). Replay of the same normalized request and key by
the same operator and tenant returns `200` and the same ID; reusing that key
with different inputs returns `409`. The single-carton request accepts one
label and a caller-supplied `sscc`. Packed product `units` does not affect
label quantity.

`GET /v1/tenants/{tenant_id}/jobs/{job_id}` (`Jobs.Operate`) returns `job_id`,
`revision_id`, `site_id`, `printer_id`, `content_sha256`, `content_length`, and
`state`. States are `pending`, `ready`, `held`, `captured`, `accepted`,
`uncertain`, and `queue_failed`. `held` is an unresolved claim or an unverified
restored job. Neither held nor uncertain output may be printed again
automatically.

For an original connected job with an uncertain receipt, check
`can_record_disposition`. If true, post `site_id`, `finding` and `evidence_ref`
to `.../jobs/{job_id}/attempts/{attempt_id}/dispositions` with an `Idempotency-Key`.
Use `unresolved`, `confirmed_output` or `confirmed_no_output`. Only an unresolved
finding can be replaced; send its ID as `previous_disposition_id` with a new key.
A finding leaves the agent receipt and job state unchanged. It does not advance
the queue or authorize another print.

### Production serial batches and reprints

Use the same submit route and operator/site/printer permissions, replacing
`data` with `production`. The top-level `revision_id` remains required:

```json
{
  "counter_id": "56000000-0000-4000-8000-000000000001",
  "publication": {
    "label_id": "55000000-0000-4000-8000-000000000001",
    "package_sha256": "<sha256 from the active publication>",
    "revision_number": 1,
    "activation": 3
  },
  "copies_per_serial": 2,
  "queue_sequence": 1,
  "records": [
    {
      "record_id": "J01-0001",
      "serial_count": 1,
      "data": {"item":{"type":"text","value":"J01-0001"}}
    }
  ]
}
```

`serial_count` and `copies_per_serial` default to one. Both are positive. A
batch accepts up to 500 uniquely identified records and 2,000 total label
instances, subject to the 2 MiB input and rendered payload limits. Each
distinct serial is bound as text into the counter's configured template field;
the client omits that field from the record. Records and their copies retain
submitted order. Failure to validate, reserve the entire range, render, or
commit rejects the entire batch. A permitted exact retry returns the same job
even after publication changes; a fresh key requires the exact current
publication.

An administrator configures a printer's ordered stream with its initial
sequence. On such a route, give each production job its intended sequence.
Out-of-order Azure deliveries cannot grant a job ahead of the cursor. A captured
or accepted receipt advances the cursor; a pending, held or uncertain position
does not. The queue still carries only job IDs.

`GET /v1/tenants/{tenant_id}/jobs/{job_id}/instances` returns committed
`{instance_id,record_id,serial,copy_number}` entries in original record, serial,
and copy order. This is a record of allocation, independent of physical output.
On the same job path, `POST .../reprints` with `{instance_ids,reason}` requires
the operator's original site access, the label's reprint role, and an
`Idempotency-Key`. For a new reprint, check `can_reprint` on the original job.
It requires retained history, reprints enabled, no restore hold and either a
captured receipt or an uncertain receipt with `confirmed_output`. Changing
retention or reprint policy does not delete evidence or settle open attempts.
The new job uses the exact stored bytes of the selected original
instances in original order, with its own attempt and audit. Existing serials,
original revision, and original data are retained. Reprint does not allocate
new serials.

### Import a verified counter

`PUT /v1/tenants/{tenant_id}/counters/{counter_id}` requires `Revisions.Publish`
and the target label's `publisher` role. Supply `label_id`, `serial_field`, `digits`,
`first_value`, `last_value`, optional `last_cycle` (default zero), and
`handoff:{source_name,source_sha256,verified_next}`. The fingerprint is the
SHA-256 of the operator's source evidence; `verified_next` is the exact live
next value as text, including zeros. Use a tenant-unique source counter key.
The service never substitutes a saved start or computes the next value from
printed history. `201` creates the counter with its cutover audit; a repeated
identical `PUT` returns `200` without resetting its cursor. A different cutover
for the same identity or source conflicts.

Production records omit the counter field. Bind it as Text in unconditional
printed content, directly or through concatenation, formatting or GS1. Using
it only in a condition, a conditional copy or a lookup key is insufficient:
the service rejects that batch with `422` before allocating any serial.

Cycle zero emits the decimal field at its configured width. An explicitly
configured subsequent cycle prefixes the decimal field with its cycle number
and `-` to prevent reuse. A request that does not fit the remaining range
conflicts without consuming any positions.

### Controlled release and order proof

For a tenant with controlled releases enabled, staff use `/v1/tenants/{tenant}/labels/{label}/release`
to read the exact candidate, current publication and expected transition values.
Submit a verified package and a reason to `/candidates`, then use `/transitions`
for review, approval, publishing and withdrawal. The service requires both the
corresponding delegated scope (`Releases.Author`, `Releases.Review`, or
`Releases.Publish`) and a stored label grant. Approval and publishing enforce
separate actors. Publish and withdrawal may also be scheduled with a UTC time
at `/schedules`; the worker rechecks the original actor's current grant and the
reviewed release before applying the schedule.

On operator change the gateway must load the station afresh, never silently
switch the identity of an active page. Before displaying or retrying saved work,
call `GET /v1/tenants/{tenant}/sites/{site}/operator/context`. This non-cacheable
response contains only `operator_id` (the authenticated human UUID) after
`Jobs.Operate` and current site assignment checks. Restore only entries owned
by this tenant, site and operator. Leave unowned and other operators' entries
untouched. Without a valid context, neither restore nor submit.

An operator uses `Jobs.Operate` for `POST /v1/tenants/{tenant}/sites/{site}/operator/lookups`
with `{"order_key":"SO-482613"}`. The response contains a bound lookup ID,
publication, allowed printer, stock, copy limit and an SVG for display as an image.
If the active template has an `operator_form`, the same preview response includes
its title and ordered field labels only. The typed record stays on the server. Operator profiles and links confer no site access.
The preview hash and length describe the corresponding ZPL bytes. For a new
controlled job, submit that lookup ID, the exact publication proof, the revision
ID and the permitted destination. The service reads the authoritative order
snapshot and compares the active publication and rendered hash in the job
transaction. A controlled tenant cannot submit a bare `data` record.
For explicit batches, supply `production` instead of a lookup.
An authorized exact replay returns the already accepted job even if its lookup
has expired or its publication has since been withdrawn. `stale_publication`,
`lookup_expired`, and `idempotency_conflict` distinguish the safe refusals.

Label mutations and checkout verification share a transaction lock scoped to
tenant and label. The agent can verify an eligible publication with read-only
database privileges; it cannot advance or withdraw the publication.

### Bind an operator order to a production counter

Drain old writers before migrating and use matching API, agent and worker
binaries. Apply the role grants and verify the exact migration history before
provisioning a binding. Existing orders and lookup snapshots remain unbound.
When converting an order, pause new lookups and let outstanding unbound
previews expire before changing the binding.

For a single carton on an unordered printer, the order provisioner can set
`operator_orders.counter_id` to a counter for the same tenant and label.
Omit its serial field from the order data. The published design must print
that Text field unconditionally, as for explicit production batches.
The service previews the current value without reserving it.
The operator submits only the scoped lookup and publication proof
with its route, revision and idempotency key. Operators cannot enter a serial.
An exhausted counter returns `409 stale_publication` at lookup. Wait for
availability before looking up the order again. If the candidate is no longer
available or does not match at submission (`409 stale_publication`), or the
lookup expired (`410 lookup_expired`), review a fresh preview and submit
its lookup and proof with a new key. A different lookup under an admitted
key returns `409 idempotency_conflict`. For a lost response, retry the
original request with the same key, even after expiry or consumption.
Use the job's `/instances` endpoint to read the allocated serial. The record
ID is the lookup UUID.

### Claim and receipt

On the dedicated mTLS ingress, the service requires the Entra app role
`Jobs.Agent` and an active certificate enrollment for that service principal.
The enrollment determines tenant, site, agent, and allowed printers. The agent
never passes these as authorization parameters. The local loopback fixture uses
a scoped bearer in place of Entra and mTLS.

- `POST /v1/agent/claims`: no body. Persist a fresh UUID v4 before sending it in
  `Idempotency-Key`. `204` means no grant; future polls use fresh keys. Both `204`
  and `200` replay exactly for the same agent/key. An abandoned attempt is held
  indefinitely rather than reassigned. This is the connected send grant.
- `GET /v1/agent/attempts`: array of unresolved claims for this enrolled agent,
  for reconciliation only. Discovery never grants permission to output a job.
- `GET /v1/agent/attempts/{attempt_id}/payload`: `200 application/octet-stream`
  until receipt. Verify length, digest and route compatibility before output.
  A terminal receipt makes this endpoint return `409`.
- `PUT /v1/agent/attempts/{attempt_id}/receipt` with `{"outcome":"captured"}`,
  `{"outcome":"accepted"}`, or `{"outcome":"uncertain"}`. The same outcome
  returns `204` after the first commit or on replay. A different outcome returns
  `409`. Unowned attempts return `404`. `captured` is a fixture result;
  `accepted` is spool or stream acceptance; neither proves a physical label.

Example `200` claim:

```json
{
  "job_id": "a0000000-0000-4000-8000-000000000001",
  "attempt_id": "a0000000-0000-4000-8000-000000000002",
  "printer_id": "carton-capture",
  "content_format": "zpl",
  "content_sha256": "c1a4c094c537d80ac46ba6624a174f3c8d501fe665a63eafcd2ea8a6411f7ed2",
  "content_length": 544
}
```

Before any spool or stream I/O, the agent must persist its sending intent in
the local journal. Preserve the result before sending the receipt. Replay the
receipt after lost HTTP acknowledgement. If there is only a sending intent
after interruption, record `uncertain` and hold the output for reconciliation.

### Administer identity

Use `POST /v1/tenants/{tenant_id}/admin/identities` on the human API with a
delegated `Administration.Manage` access token and an `identity_admin`
membership in the requested Vellum tenant. Use the Entra **object ID** (`oid`)
of each person or service principal, rather than a display name or application
client ID. A single operation returns `{"changed":true}` when it changes
the database; a repeat with no change returns `{"changed":false}`. Changes
and their audit entries commit together. Administrators cannot use this
endpoint to grant themselves a work role or site assignment.

- Assign or remove a `publish`, `operate` or `analyze` membership:
  `{"operation":"role","subject":"<human_oid>","role":"operate","assigned":true}`.
  To operate, the person also needs an assignment to the intended site:
  `{"operation":"operator_site","subject":"<human_oid>","site":"<site_uuid>","assigned":true}`.
  Use `assigned:false` to remove one site. Removing `operate` removes its site
  assignments; assigning the role again does not silently restore them.
- For inline label analysis, use `{"operation":"role","subject":"<human_oid>","role":"analyze","assigned":true}`.
  The tenant membership requires the separate delegated `Labels.Analyze` scope.
  It grants no publishing, operator, site or stored package access. Stored versions
  require `Releases.Review` and a `reviewer` grant on that specific controlled
  label instead. The loopback fixture uses a human bearer and the same database
  grants without Entra scopes. Neither agent nor app-only identities qualify.
- Remove a person's publishing, operating and inline analysis access in that tenant:
  `{"operation":"revoke_human","subject":"<human_oid>"}`. Their history remains
  available to auditors. Label-specific releases and designated privileged
  memberships have their own approval and revocation procedures.
- Register a site agent:
  `{"operation":"agent","agent":"<agent_uuid>","site":"<site_uuid>","enabled":true}`.
  Assign an existing printer at that site:
  `{"operation":"agent_printer","agent":"<agent_uuid>","site":"<site_uuid>","printer":"carton-capture","assigned":true}`.
  Use `assigned:false` to prevent new grants on that printer. Existing grants
  remain tied to the agent for reconciliation and receipts.
- Enroll an active agent certificate by supplying its lowercase SHA-256 of
  the leaf certificate DER, the Entra service principal object ID, and the
  leaf expiry in RFC 3339:
  `{"operation":"enroll_certificate","agent":"<agent_uuid>","site":"<site_uuid>","principal":"<service_principal_oid>","certificate_sha256":"<64 lowercase hex>","not_after":"2027-01-01T00:00:00Z"}`.
  Use `{"operation":"revoke_certificate","agent":"<agent_uuid>","site":"<site_uuid>","certificate_sha256":"<64 lowercase hex>"}` to remove that pin. To rotate, enroll and
  verify the new certificate before revoking the old one. A pin cannot be
  reassigned to a different agent or principal through a repeated enrollment.
  To revoke the agent's access and all its pins, set `enabled:false`. Keep the
  agent and its attempts for reconciliation; re-enabling needs a new certificate
  enrollment before the agent can connect again.

Set up `identity_admin`, `audit_tenant` and `audit_site` memberships through
the approved private PostgreSQL bootstrap. The identity API cannot assign
those privileges. Revoke them by removing the corresponding membership.
For `audit_site`, insert each permitted `(tenant_id, site_id, subject)` in
`site_auditors`; deleting the `audit_site` membership also removes those site
grants. Auditing does not grant operation or printing rights.

### Inspect and replace a site agent

Use `GET /v1/tenants/{tenant_id}/sites/{site_id}/admin/fleet` on the human
API with `Administration.Manage` and the tenant's `identity_admin` membership.
The response is a read-only site snapshot: `tenant_id`, `site_id`, `as_of`,
`items` and `next`. Read all pages (up to 200 items each) by sending each
non-null `next` as the URL-encoded `after` parameter on the same path.
Each page uses a fresh database snapshot. Refresh from the start after edits
or concurrent changes before acting on a roster.

- `agent`: `agent_id`, `enabled`, `enrollment_available` (an unexpired
  enrollment exists), `last_contact`, `contact` and `needs_reconciliation`
  (missing receipts plus uncertain receipts without a terminal finding).
  Enrollment and enablement are separate. The inventory returns no certificate
  or principal details.
- `printer`: `printer_id`. Agents and printers appear even without an
  `assignment` linking their `agent_id` and `printer_id`.
- `attempt`: `attempt_id`, `agent_id`, `printer_id`, `claimed_at`, `offline`
  and `state`. `awaiting_receipt` includes reserved offline work; follow its
  original journal procedure. An `uncertain` attempt stays visible after
  `confirmed_output` or `confirmed_no_output` removes it from both the fleet
  and label policy counts. Offline uncertainty still counts.

`last_contact` is the server's sampled time of an authenticated, enabled
agent's ordinary claim or receipt request, or a successful offline checkout
or receipt (including an exact retry), at most once per minute. Even an
empty or fenced ordinary claim can count. `recent` means within five minutes of
`as_of`; otherwise it is `stale`. `never` means no sample is available
(`last_contact: null`). Reads and disconnected printing do not refresh this time.
Contact is not a readiness, connectivity or successful printing check.

For a controlled handoff, use the audited identity operations above:
register and enroll a distinct replacement agent, remove the old printer
assignment, assign the replacement and read back the site. New eligible jobs
can go to the replacement. Existing grants remain pinned to the original
agent. Keep that agent enrolled for its outstanding receipts and reconcile
its journal and uncertain outcomes before disabling it with `agent` and
`enabled:false`. Read back the disabled row and removed enrollment. Neither
stale contact nor retirement justifies a retry, grant transfer or queue skip.

### Export audit history

The human API requires the delegated `Audit.Export` scope as well as the
applicable Vellum grant. `GET /v1/tenants/{tenant_id}/audit` requires
`audit_tenant` and returns tenant-level events. It excludes site events.
`GET /v1/tenants/{tenant_id}/sites/{site_id}/audit` requires an explicit
`audit_site` assignment to that site, even for a tenant-level auditor.

Provide URL-encoded RFC 3339 `from` (inclusive) and `to` (exclusive), at
most 31 days apart. Use a completed time window for repeatable pages. Each
response downloads `vellum-audit.json` with at most 1,000 events, oldest
first. While `next` is present, repeat the same scope and window with its
`recorded_at` as `after_time` and its `event_id` as `after_event`.
Reports contain only audit metadata,
including the event actor and object references, and record each successful
export. They do not contain label contents, source records, tokens or
private keys.

### Prepare and reconcile an offline print

While connected, an authorized site operator submits
`POST /v1/tenants/{tenant}/offline/jobs` with an `Idempotency-Key` and
`site_id`, `agent_id`, `printer_id`, `stock_id`, `revision_id`,
`expires_unix_ms`, and `production`. Use the production shape above with one
record, one serial and one copy, with no ordered queue sequence. Set expiry
within one hour of preparation. The selected route must allow the exact
released stock, ZPL, and 203 dpi in `printer_stock_profiles`; the stock
fingerprint is the SHA-256 of the serialized typed `Template.stock`.

Successful preparation returns the request selection. It pins the released
revision, reserved serial, payload and attempt together. Preparing creates no
outbox row. The managed agent stages the selection with
`POST /v1/agent/offline/{job}/checkout`. Checkout rechecks the active release,
stock, and enrolled scope. It binds the prepared bytes to the original
enrollment and journal. A different journal cannot claim the same work.

The original agent reconciles its journaled outcome and timestamps with
`PUT /v1/agent/offline/{job}/receipt`. Exact replay returns `204`, including
after expiry or a dispatch-epoch change. A changed outcome or timestamps
conflict. Ordinary claim, payload and receipt routes cannot deliver an offline
attempt. An expired, unconsumed reservation never returns to the serial pool.
See [prepared offline prints](../PRINTING.md#prepared-offline-prints) for the
managed CLI workflow.

## Service processes

Build with `cargo build --locked --release --manifest-path service/Cargo.toml`.
The `vellum-service` processes are `migrate`, `api`, `agent`, and `worker`.

**First serial-production upgrade (applied 0001 + 0003): maintenance only.**
Pause submissions and publication changes, suspend restarts and autoscaling,
close grants under the expected epoch as described below, and drain authorized
attempts and outbox work. Reconcile journals and receipts. Stop every old API,
agent and worker, block old database and storage access including restart paths,
and verify no writers or sessions remain. A closed grant only prevents new
claims; neither an old migrator refusal nor an epoch change isolates writers.

Keep the fence closed. Verify successful 0001 and 0003 checksums, run the new
migrator to add 0002, and verify all three checksums. If acknowledgement is lost,
inspect history and resume with that same migrator. Stop on a dirty or divergent
history. Reapply matching grants and check effective roles before starting only
the new generation on a fresh closed epoch. Verify publication, lookup and
same-key replay before separate print release. On failure stay closed and
repair forward; never reactivate the pre-production revision or remove 0002.

**First offline and administration upgrade (0001-0003 to 0001-0006):**
Use a maintenance window, not an overlapping rollout or traffic rollback.
The previous service has no startup history check. Pause submissions and
publication changes, disable automated deployments and restarts, close claims
under the expected epoch, and drain authorized work. Reconcile outstanding
attempts and journals. Stop all old API, agent and worker instances, isolate
their database and storage access, and verify no writer sessions remain.
Closing grants alone does not stop old writers.

Preserve a baseline of production jobs, outbox, queue positions, counters,
receipts, memberships and audit rows. Verify the three successful checksums,
then run the six-migration binary's `migrate` once. Migrations 0004 (telemetry),
0005 (offline history) and 0006 (administration) are ordered steps, not serving
boundaries. Allow for the audit table rewrite and index build in 0006. Compare
existing audit rows by ID and all original columns: `details` starts null and
each new `export_id` must be non-null, distinct and stable on migration resume.
After a lost acknowledgement inspect history and resume only with the same
migrator. Stop on a dirty or divergent history.

Keep old revisions isolated. Verify all six checksums and reapply the matching
grants. Check each API, agent and worker login independently with
`check-compatibility` before admitting new writers on a fresh closed epoch.
Verify retained publication, scoped lookup, exact job replay, counter and queue
continuity before separate print release. Configure stock under the print lock
before enabling offline preparation. On failure stay closed and repair forward;
never remove migrations or reactivate a three-migration writer.

**Upgrading from 0006–0010:** Pause new work, close claims, reconcile outstanding
attempts and drain and isolate all old writers as above. On an app-free target,
run the target release's `migrate` through 0011 in order in one maintenance
window. Migration 0009 does not grant anyone permission to change retention
policy. Migration 0011 replaces the membership role check, preserving existing
rows and assigning nobody `analyze`. Allow for validation of `memberships`
under a table lock. Compare grants before and after the upgrade.

Reapply `deploy/postgresql-grants.sql` and run `check-compatibility` separately
as API, agent and worker. No extra database privileges are needed. Keep exact
migration bytes (LF); stop on checksum drift. Older binaries reject the new
history and cannot revoke `analyze`. Use only same-schema signed revisions
for canary or rollback; repair forward rather than removing a migration. Keep
new review traffic gated until supported and release printing separately.
See [signed rollout and rollback](../infra/README.md#signed-rollout-and-rollback).

`api`, `agent` and `worker` check the exact successful SQLx migration versions
and checksums before serving or processing work. `vellum-service check-compatibility`
runs the same read-only check with the destination role's database configuration.
Azure requires `VELLUM_EXPECTED_DATABASE_HOST` and the live `vellum` database.
Success returns zero and one stdout JSON line with `schema` (`vellum.db-compat.v1`),
`database` and `history_sha256`. The digest covers one `version:checksum` line
per up migration in numeric order (decimal version, lowercase hex SQLx checksum,
LF including the last line). Diagnostics go to stderr.

Isolate incompatible incumbents before schema changes. Run `migrate` separately
and apply the role grants before checking each candidate and retained serving
revision. Bind fresh results to the verified image, role, target and rollout
generation through activation. A saved JSON line cannot establish eligibility.

Run migrations as a dedicated role before starting or promoting a
revision. Runtime processes need a database role with the relevant table
privileges but no DDL access; use distinct roles and short-lived system
credentials where available.

- Set `VELLUM_MODE=azure` and supply `DATABASE_URL` from the environment's
  configuration; the service enforces PostgreSQL TLS with hostname verification.
  With `VELLUM_DB_AUTH=managed-identity`, omit the password and supply the
  PostgreSQL Entra role name and server FQDN. The Azure SDK obtains a PostgreSQL
  access token using `AZURE_CLIENT_ID`; new connections use the refreshed token.
  In a disposable password-auth sandbox, provide `DATABASE_URL` from its secret
  manager. Apply `deploy/postgresql-grants.sql`, then grant the matching
  `vellum_api`, `vellum_agent` or `vellum_worker` role to each runtime principal.
- Runtime roles use `AZURE_CLIENT_ID` (user-assigned identity), `VELLUM_BLOB_URL`
  (private container HTTPS URL), and `VELLUM_QUEUE_URL` (queue HTTPS URL).
  Public access and shared keys are unnecessary. Only the API uploads blobs, the
  agent reads payloads, and the worker sends, receives and deletes queue messages.
- `api` and `agent` use `VELLUM_LISTEN`, `VELLUM_ENTRA_TENANT`, and
  `VELLUM_ENTRA_AUDIENCE` (v2 API application ID). On `api`,
  `VELLUM_STUDIO_DIST` optionally serves built static studio assets on the same
  origin. Both expose `GET /healthz`; only `agent` serves the production agent
  endpoints. Its backend must be reachable only through its Container Apps
  ingress with client certificates required, which overwrites
  `X-Forwarded-Client-Cert`. New grants also require a `VELLUM_CLAIM_EPOCH` UUID
  matching the enabled database grant epoch. Without the epoch, both the agent
  and local fixture surfaces allow reconciliation and receipt replay but cannot
  grant new attempts.
- Use Entra single-tenant v2 access tokens and include `idtyp` as an optional
  access-token claim for the app-role flow. Configure `Administration.Manage`,
  `Audit.Export` and `Labels.Analyze` as separate delegated scopes on the
  existing API audience for the approved human clients that need them.
  Bootstrap tenant and site rows, printers, and privileged memberships privately;
  use the identity API for ongoing work role and agent assignments.
- `VELLUM_MODE=local` requires a loopback listener and loopback emulator URLs.
  `VELLUM_LOCAL_IDENTITIES` maps the hex SHA-256 of ephemeral local Bearer
  credentials to fixture actors; it has no effect in Azure mode.

Database transactions commit jobs and their outbox rows together. Immutable
blob writes precede database references, so an interrupted request can leave an
unreferenced object and cannot expose a job with missing output. Identical
uploads verify existing bytes. The worker uses bounded retry/backoff and
durable quarantine for invalid/missing job IDs. The queue contains only IDs;
readiness is durable before a queue acknowledgement and repeated IDs cannot
reopen an attempt. Keep at least one worker available for DB-origin outbox work.

Structured logs include identifiers and state transitions but no request data,
label bytes, credentials, or tenant enrollment details. Alert on dispatch
exhaustion, failed messages, old pending/held jobs and uncertain receipts.
New migrations create the print grant switch closed. To drain, pause operator
submission and run an admin transaction that takes
`SELECT pg_advisory_xact_lock(48173905)` then sets `print_grants.enabled` to false
for the expected epoch. Check the affected row before committing. Let already
granted attempts finish or reconcile them from their journals; replays and
receipts still work during the drain. To reopen, use the same lock and update
the closed expected epoch to a fresh UUID matching the new agent revision, then
enable it. Put both fields in the same update. Old replicas cannot grant new
attempts once the epoch changes.

During a restore, keep ingress, operator submissions and workers disconnected
until the isolated target has a fresh epoch with `enabled=false` and
`restoring=true`, set under the same advisory lock. The service also blocks new
submissions and new grants while `restoring=true`. Record the reviewed snapshot:

```sh
vellum-service prepare-restore "$closed_epoch" "$operator_id" "$snapshot_evidence"
```

Preparation writes `restore_epochs` and holds every restored job without a
database attempt. A row may have been ready before a handoff that appears only
in an agent journal after the restore point. Preserve that witness without
inventing an attempt or receipt:

```sh
vellum-service hold-restored-job "$job_id" "$closed_epoch" "$operator_id" "$journal_reference"
```

Jobs without journal coverage remain held. Reconcile journals including
attempts absent from the snapshot. For each held job whose evidence rules out
any grant or possible output, run:

```sh
vellum-service recover-job "$job_id" "$closed_epoch" "$reviewed_payload_sha256" \
  "$operator_id" "$journal_evidence_reference"
```

Use an independently approved operator UUID and the exact non-secret reference
to the reviewed evidence. Run from the private restore environment with the
`vellum_recovery` database role and Blob Reader identity. The command uses the
same database and storage settings as the service. It verifies the expected
closed epoch, job state, revision digest, and exact payload digest and length.
It clears that hold and commits a `restore_recoveries` record with the evidence
reference and database principal. If an outbox send survived but readiness did
not, it repairs the readiness marker without a new send. A job with an unsent
outbox keeps its normal dispatch path. Jobs with any possible output remain
held across worker readiness and future epochs.

Before reopening, require the exact epoch's preparation record and verify that
every outstanding job has a database attempt, a persistent hold, or a
clearance for that epoch. Use the same lock to set `enabled=true` and
`restoring=false` for the expected epoch. Never use queue replay or an older
snapshot as authority that a label was not handed off.

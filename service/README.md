# Vellum service

The first service profile publishes an immutable revision and submits one
4 × 6-inch carton label per job as 203 dpi ZPL. It uses the workspace renderer
and accepts existing `.vpack` files. The local studio and CLI still work
independently. Only an outbound, enrolled site agent can receive output.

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
membership. Operators can access jobs only for their assigned sites. A cross-tenant
or inaccessible object is never returned. An error from the application is
`{"error":"unauthenticated|forbidden|not_found|conflict|invalid_request|unavailable"}`;
framework errors for malformed JSON/URLs and oversized requests use their HTTP
status. Retry transient failures with the original idempotency key.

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
`Idempotency-Key`. Only eligible captured history on the original route can be
selected. The new job uses the exact stored bytes of the selected original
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
Production batches use the separate `production` proof and counter contract.
An authorized exact replay returns the already accepted job even if its lookup
has expired or its publication has since been withdrawn. `stale_publication`,
`lookup_expired`, and `idempotency_conflict` distinguish the safe refusals.

Label mutations and checkout verification share a transaction lock scoped to
tenant and label. The agent can verify an eligible publication with read-only
database privileges; it cannot advance or withdraw the publication.

### Claim and receipt

On the dedicated mTLS ingress, the service requires the Entra app role
`Jobs.Agent` and an active certificate enrollment for that service principal.
The enrollment determines tenant, site, agent, and allowed printers. The agent
never passes these as authorization parameters. The local loopback fixture uses
a scoped bearer in place of Entra and mTLS.

- `POST /v1/agent/claims`: no body. Persist a fresh UUID v4 before sending it in
  `Idempotency-Key`. `204` means no grant; future polls use fresh keys. Both `204`
  and `200` replay exactly for the same agent/key. An abandoned attempt is held
  indefinitely rather than reassigned. This is the only send grant.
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
  access-token claim for the app-role flow. Register the actor's `oid` in tenant
  memberships independently of Entra scopes. For agent enrollment pin the leaf
  DER SHA-256, expiry, and app principal object ID in `agent_certificates`; add
  the new pin before rotating and remove the old pin after cutover. Provision
  membership, printer and enrollment rows through authorized administration.
  To revoke one printer's eligibility without changing history, delete that
  `agent_printers` assignment under `pg_advisory_xact_lock(48173905)` in the
  administration transaction. Preserve the agent row, prior attempts and
  receipts; existing grants and receipt replays remain pinned to the agent.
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

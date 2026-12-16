# Vellum production integrations

`vellum-integrations` is a CLI and Rust SDK for reviewing labels and mapping
upstream records to an exact Vellum revision for the jobs API. It shares
Vellum's typed `ir::Record` and never sends print streams to devices.

## Review a label through the API

The [OpenAPI 3.1.1 contract](../service/openapi.json) defines three JSON POSTs
under `/v1/tenants/{tenant}`. The Rust `Client` methods take a tenant UUID and
a borrowed request; all request and response types are available under
`vellum_integrations::review`. Ordinary SDK builds use the shared contract
without the rendering engine.

| Method | Route | Input → report |
| --- | --- | --- |
| `inspect_label` | `/label-inspections` | `InspectRequest` → `InspectResponse`: design, variables, paint order and losses |
| `preview_label` | `/label-previews` | `PreviewRequest` → `PreviewResponse`: one PNG, target receipt and evidence, or blockers |
| `verify_label` | `/label-verifications` | `VerifyRequest` → `VerifyResponse`: ordered independent cases, checks and aggregate verdict |

Use the authenticated API gateway with the caller's delegated human bearer.
Inline designs need `Labels.Analyze` and tenant `analyze` membership. A
`stored_version` requires `Releases.Review` and the label reviewer grant instead.
Pin `label_id`, `revision_number` and the SHA-256 of the **whole** package, not
the inner template. Never follow a moving latest version on a conflict.
Loopback fixtures require a human bearer with the corresponding stored grants.
Keep the bearer outside the request document. Neither agent credentials nor
app-only tokens are suitable. Reviews need no printer, site or idempotency key.

With `VELLUM_URL` set to the service base URL, the authorized bearer injected
as `VELLUM_TOKEN`, and `TENANT` set to its tenant UUID, run the
[SDK example](examples/review_sdk.rs) from the repository root:

```sh
cargo run --locked --manifest-path integrations/Cargo.toml --example review_sdk -- \
  --tenant "$TENANT" preview < crates/label-review/fixtures/preview-badge.json > gateway.json
```

Use `inspect` or `verify` for the corresponding requests. The very same
[badge request](../crates/label-review/fixtures/preview-badge.json) works with
[`vellum label preview` offline](../README.md#inspect-preview-and-verify-a-draft).
In a Rust integration, pass the typed record from `WorkflowProof::Prepared`
directly instead of converting identifiers to numbers or substituting strings
into printer commands:

```rust
use vellum_integrations::{Client, review::{PreviewRequest, PreviewResponse, Source, Target}};

fn preview(client: &Client, tenant: uuid::Uuid, source: Source, data: &ir::Record)
    -> Result<PreviewResponse, vellum_integrations::ReviewClientError>
{
    client.preview_label(tenant, &PreviewRequest {
        source, data: data.clone(), target: Target::default(), strict: true,
    })
}
```

Treat `200` as a report, not permission to print. `PreviewResponse::Blocked`
has no image; only `Verdict::Pass` clears verification. For `Rendered`, call
`preview.decode()` for the PNG. The SDK checks the input identity, byte count,
SHA-256 and target receipt; a ZPL receipt describes compiled target bytes, not
the PNG or device behavior. Keep reports, artwork and hashes private. Compare
like engine versions and targets, and rebaseline changes deliberately.

Requests are limited to 2 MiB, results to 8 MiB, and individual artifacts to
2 MiB. A suite allows 16 cases, 64 requirements and 256 table rows total before
filtering. Supply both `format` (`png` or `zpl`) and `dpi` (203, 300 or 600) in a
suite; preview defaults to PNG at 203 dpi. Strict interpretation is the default.
Only inspection and preview can set `strict: false` to explore approximations.

`ReviewClientError::Request` identifies local contract errors; `Report` means
an oversized, malformed or inconsistent result. `Http` retains `status`, an
optional bounded `error` code and `retry_after`; redirects are disabled. The
client makes up to three identical attempts only for transport failures, 429
or 503. Delays over five seconds are returned to the caller. Fix invalid
requests (400/413/415/422), denied access (401/403/404) or a pin mismatch (409)
before trying again. [Wire tests](tests/label_review.rs) use a loopback peer and
real serialized engine reports, not a live tenant.

## Translate a wrapped thermal design locally

[The Rust example](examples/wrapped_thermal/main.rs) implements
`label_review::LabelTranslator::translate(bytes, mapping) -> Result<TranslationV1, _>`.
It uses an independently authored XML layout, not the flat record XML adapter
or a vendor file format. Run from the repository root. The example writes a
single `source` JSON object to standard output. It needs no service, credentials,
printer or sample data.

```sh
fixtures=integrations/fixtures/label-review
for state in disabled enabled; do
  cargo run --locked --manifest-path integrations/Cargo.toml --example wrapped_thermal -- \
    "$fixtures/ticket-$state.xml" --mapping "$fixtures/ticket.mapping.json" > "$state.source.json"
done
```

The [two layouts](fixtures/label-review/) differ only in `enabled`. Both have a
literal “Seat B7” heading, a mapped `[[Event]]` field, and a declared `tickets`
table. An enabled detail renders the `[[Place]]` column once per `[[Assigned]]`
row using a typed Boolean condition and `repeat_rows`. A disabled detail retains
its source span, binding roles and `details` ID without adding a printable layer.
The [suite](fixtures/label-review/ticket.suite.json) supplies two different seats.
The heading is never evidence of either cell.

With `vellum` and `jq` on `PATH`, inspect the inactive fragment, then replay the
first case against the enabled design. These commands assemble complete API
requests; the translator never receives a sample row.

```sh
jq '{source:.}' disabled.source.json | vellum label inspect - > disabled.inspect.json
jq '{fragments, diagnostics}' disabled.inspect.json
jq --slurpfile suite "$fixtures/ticket.suite.json" \
  '{source:., data:$suite[0].cases[0].data, target:$suite[0].target}' \
  enabled.source.json > enabled.preview.json
vellum label preview enabled.preview.json --png ticket.png > ticket.preview.json

for state in disabled enabled; do
  jq --slurpfile suite "$fixtures/ticket.suite.json" '{source:., suite:$suite[0]}' \
    "$state.source.json" > "$state.verify.json"
done
vellum label verify disabled.verify.json > disabled.report.json  # expected exit 2
vellum label verify enabled.verify.json > enabled.report.json    # expected exit 0
jq '{verdict, origin:.identity.translation, output:.cases[0].output, checks:.cases[0].checks}' \
  disabled.report.json enabled.report.json
```

Both cases should render. The disabled version fails `seat-line` for source
rows 1 and 2 with `required_output_missing` and `inactive_source`; the enabled
version passes separately for B7 and B8. Compare `output.content_sha256` for
the compiled ZPL separately from the PNG and from the source hashes. Pass
`enabled.verify.json` unchanged on stdin to the gateway example with `verify`
to review the same source and suite remotely. An unmapped literal capture is
artwork, not proof that current data reached a particular element.

The example accepts only the shown unqualified UTF-8 layout v1 (16 KiB, 32 XML
nodes) and a separate [mapping](fixtures/label-review/ticket.mapping.json) up to
4 KiB. Use identifiers beginning with a letter, then ASCII letters, digits or
underscores (32 characters total). Use exact whole-field `[[Name]]` placeholders.
The XML stock is mandatory in millimetres. Dots are interpreted at its `dpi`
(203, 300 or 600); `^PW` and `^LL`, when present, must agree to the nearest dot.
The adapter records which dimensions were supplied and which were in the stream.
Only a single `^XA`…`^XZ` format with up to 16 `^FO`/`^A0N`/`^FD`/`^FS` text
fields and one optional fixed detail region is supported. Omit `detail` from
both inputs for a complete thermal document. The example rejects unknown
commands, lossy imports, unused mappings, ambiguous sections, DTDs, entities,
external references and scripts. It never substitutes records into commands.

`original_sha256` and `mapping_sha256` cover the respective files byte for byte;
`metadata.stream_sha256` covers the embedded thermal text. `document_sha256`
covers the normalized typed document, including token mappings on thermal
sources. These are adapter-reported origins, not evidence of rendered output.
The example embeds the [F03 Latin test subset](../qualification/f03/README.md#test-font-provenance)
for enabled rows. Include its attribution and [OFL text](../qualification/f03/fonts/OFL-1.1.txt)
when redistributing those translated files.

## Submit a carton file

Build from the repository root:

```sh
cargo build --locked --manifest-path integrations/Cargo.toml
```

Register a site printer in Vellum and use the exact published revision ID
approved for the source. Configure `VELLUM_URL` with the service's HTTPS base
URL and inject `VELLUM_TOKEN` through the scheduler's credential mechanism.
The current service uses a bearer credential with `Jobs.Operate` and the
appropriate tenant/site assignment. HTTP is allowed only on loopback IPs for
the local fixture. Credentials are not part of the mapping file.

```sh
integrations/target/debug/vellum-integrations submit-csv \
  --mapping wms-cartons.v1.json complete-cartons.csv > carton-results.jsonl
integrations/target/debug/vellum-integrations status \
  --tenant <tenant-uuid> <job-uuid>
```

Start with the synthetic [WMS mapping](fixtures/wms-cartons.mapping.json).
Replace its tenant, site, printer and revision with your approved route.
Assign a fresh `source_id` to each upstream feed and keep it stable across
all mapping versions for that feed. Use an immutable upstream item-event
identifier (including any identifier namespace needed for uniqueness).
Mark identifiers such as SSCCs, lot codes and GTINs as `text` to retain leading
zeros. `integer`, `decimal`, `boolean` and ISO calendar `date` are available
through Vellum's typed record. The jobs API currently accepts exactly one label
per submission; rows asking for any other count are reported without submission.
The file format is UTF-8 CSV, with one physical line per record (up to 64 KiB),
including the header. Quoted commas and doubled quotes work. A quoted field
with line breaks is rejected as a single record; its continuation lines are
never submitted. `row` is the physical record start after the header. An
unclosed quoted field leaves the rest of the file ambiguous and unsubmitted.

For unattended file delivery, stage each complete file under a temporary name
and rename it atomically into the scheduler's intake location. Invoke the CLI
with the exact mapping file for that batch. Archive the input, mapping and
JSON Lines reports with appropriate access controls. Reports retain source item
IDs, requested copies, keys and admitted job IDs, but omit label field values.
The service remains the job ledger. `submitted` is an admission receipt; use
`status` for the current service state.

The exit code is `0` if every row was admitted (including replays), `2` if
the file was processed with one or more failed rows, and `1` for setup, input,
or report-writing failure. Filter `invalid_record` and `rejected` reports for
review and correction. Keep `unconfirmed` input with its mapping and retry
the same source item, payload and service actor. Short transient faults are
retried automatically with the same idempotency key; long service-directed
delays are left to the scheduler in `retry_after_seconds` when supplied.
A disconnected response may already have
created a job. A resubmitted file safely replays admitted rows under the same
service actor; a changed payload for an admitted item returns `409`.

Keep mapping versions as separate immutable configuration files. Roll back
new intake by selecting an earlier version. For outstanding work, always retain
the mapping used to submit it. Changing the mapping version does not change
the source idempotency key or make an admitted job eligible to print again.

## Prepare and submit a routed workflow

A workflow is a UTF-8 JSON document with two arrays: `routes` contains
`{"name":"carton","mapping":{…}}` entries whose `mapping` objects use the
same schema as `submit-csv`; `items` contains ordered
`{"route":"carton","record":{…}}` entries with flat JSON source fields.
Set the exact approved revision, site and printer in each mapping. All
routes in a workflow share its tenant, source ID and item key column. A
route only takes effect when explicitly selected, so an unknown route
gets an item error. Reusing an admitted item key with a different route
or data conflicts at the service under the same actor.

```sh
vellum-integrations prepare-workflow --snapshot retained/request.json workflow.json > prepared.jsonl
```

`prepare-workflow` runs without a service connection and reports the
exact mapped `data` (including its types), route and key for each valid
item. In a private directory, extract the `data` for the intended item
into a JSON file, and use the verified package for that exact revision:

```sh
jq -c 'select(.row == 1 and .status == "prepared") | .data' prepared.jsonl > carton.json
vellum print approved.vpack --dry-run --format zpl --data carton.json
vellum compile approved.vpack --format zpl --data carton.json --output proof.zpl
```

Preparation does not grant print permission. Submit through the scoped jobs
API for an approved route, then use `status` to compare the service's render
length and digest with the proof. The service and its authorized site agent
own dispatch; this workflow does not open a printer connection or retrieve an
agent payload.

After reviewing the proof, submit the exact snapshot produced by
`prepare-workflow`. Keep the snapshot private and immutable; the producer's
file may change while proof is being reviewed. Replay the same retained
snapshot as the same service actor.

```sh
vellum-integrations submit-workflow --retained \
  --reports retained/outcomes.jsonl retained/request.json
vellum-integrations submit-workflow --retained \
  --reports retained/replay.jsonl retained/request.json
```

The CLI writes and syncs each outcome to a fresh JSON Lines file in input
order before delivering the report stream on standard output. If a
downstream report reader fails, it can
read or forward the retained reports without submitting again. Keep
snapshots, proof and reports in a private directory. SDK callers can use
`Workflow::from_reader`, `Workflow::proof` and `Workflow::submit`, passing a
per-item report callback, or `Workflow::submit_to_receipts`, which syncs
all outcomes before handing them back for delivery. The SDK example
(`examples/workflow_sdk.rs`) takes the retained request and a fresh receipts
path and uses the same delivery order as the CLI.

### Route joined cartons by quantity

From the repository root, pass two approved mappings shaped like
`integrations/fixtures/carton-lookup.mapping.json` and a UTF-8 JSON array of
flat joined records with the columns in `integrations/fixtures/carton-lookup.sql`.
Use integer `units`, `total_grams` and `copies` (one copy per job). The example
selects the first mapping for one unit and the second for 2–10. Missing,
non-integer and out-of-range quantities select the unconfigured `invalid_units`
route so the row stays visible as `invalid_record`. Input rows cannot supply
destinations. Keep the generated files in a private directory.

```sh
python3 integrations/examples/route_cartons.py single.json multi.json cartons.json > workflow.json
vellum-integrations prepare-workflow --snapshot retained/cartons.json workflow.json > proof.jsonl
# After reviewing the proof:
vellum-integrations submit-workflow --retained --reports retained/results.jsonl retained/cartons.json
```

Exit 2 means some rows failed; reconcile each one-based `row` against the
retained items, including invalid rows without keys. Never automatically
resubmit `rejected` or `invalid_record` rows. After at most three attempts,
or earlier for a long delay, an `unconfirmed` row may already have a job.
Honor `retry_after_seconds` before retrying. For a bounded recovery pass,
copy the retained routes and only the due items unchanged into a fresh
workflow, keeping their original row numbers separately. Use the same actor
and fresh report paths; match recovery by source and idempotency key, not
the renumbered row. Keep unresolved items for review.

## Ingest tab-delimited and XML exports

Run `submit-tsv --mapping mapping.json orders.tsv` for tab-separated fields,
with the same UTF-8, single-line records and quote handling as CSV. With
`submit-xml --mapping mapping.json orders.xml`, use a complete UTF-8 document
containing `<records><record>…</record></records>`. Each child element inside
a record is one named source field containing text. For example:

```xml
<records>
  <record>
    <item_id>000042</item_id>
    <due>2026-02-03</due>
    <title>Café 箱</title>
    <copies>1</copies>
  </record>
</records>
```

Use the mapping to declare `item_id` as text and `due` as a date. XML fields
are unqualified, without attributes or nested elements; duplicate field names
fail their record. XML documents with invalid syntax or a DTD are refused
before any row is submitted. The XML input limit is 16 MiB. Both commands
also accept `-` for standard input.

Use `submit-xlsx --mapping mapping.json --sheet Cartons orders.xlsx` for a
named worksheet in an XLSX values export. Put unique text headers in row 1.
Store carton IDs, GTINs and other identifiers in text cells: applying a
visual leading-zero format to a numeric cell does not restore the original
identifier. The adapter reads Unicode strings, native booleans and numbers,
and native or ISO dates containing an entire calendar day. Use literal
exported values; formula cells and spreadsheet errors invalidate their
row without stopping later rows. Blank rows are skipped. Input archives are
bounded to 16 MiB compressed, 64 MiB expanded and 500,000 cells in the
selected worksheet.

## Ingest JSON documents or JSON Lines

Use `submit-json --mapping mapping.json orders.json` for a complete UTF-8
JSON array of records. The command validates document syntax and the outer
array before submitting anything. The limit is 16 MiB and 100,000 items.
Each array element has a one-based report ordinal. Non-record elements, invalid
field values and items over 64 KiB fail individually. Validate item IDs as text
in the same mapping used by other sources.

Use `submit-json-lines --mapping mapping.json events.jsonl` for flat JSON
objects, one per line. Use `-` for standard input. Each object can contain
strings, signed integers, decimals or booleans. A mapping accepts native
numeric and Boolean values when their types match. Item IDs and label text
fields require strings; dates use strings in `YYYY-MM-DD` form. A missing
mapped value, duplicate JSON key or malformed line is reported without
stopping later lines. Archive delivered events before reading them from
standard input if the upstream sender cannot replay them. The command
does not subscribe to or settle deliveries with a message broker.

## Consume a JetStream event

Configure a durable pull consumer on the operator's JetStream stream with
explicit acknowledgements, `AckWait` of at least 45 seconds, finite
`MaxDeliver` of at least two, and no custom backoff. A delivery contains one
flat UTF-8 JSON record of up to 64 KiB. The mapping's `item_key_column`
identifies the immutable upstream event; broker sequence numbers identify
delivery evidence, not print jobs.

```sh
vellum-integrations submit-jetstream --mapping mapping.json \
  --broker tls://broker.example:4222 --stream WMS --consumer vellum --archive retained/events
```

Inject `VELLUM_EVENT_TOKEN` for the broker and `VELLUM_TOKEN` for the job
service. Plain `nats://` is only available on loopback for the local
contract fixture. The archive must be a private directory. Each invocation
pulls at most one delivery; an empty pull exits successfully with no report.
It retains a source snapshot before submitting and writes the per-item
report before acknowledging a terminal result. Review `invalid_record`
and `rejected` reports. For `unconfirmed`, the broker retries the same event
after the reported delay (five seconds if absent) until its delivery limit.
Keep the archived outcome and monitor the consumer's exhaustion advisories.
A retry does not depend on a separate job ledger. Use `submit-event` to
replay a retained event without connecting to JetStream.

## Join database records

Use `submit-sqlite` with a read-only SQLite database or a consistent,
versioned source snapshot. The connector uses bundled SQLite 3.54.1.
Deploy a single approved `SELECT` query file that projects the
mapping's named columns and specify an `ORDER BY` for deterministic intake.
The connector denies writes, database attachments, extensions and virtual
tables. Bind every `:name` parameter as `--param name=value`; parameters
are bound as text and are not substituted into the SQL. Keep leading-zero
identifiers as SQL `TEXT`. Project booleans as the strings `true` and `false`.

```sh
# Disposable SQLite snapshot built from synthetic ERP, WMS and MES sources:
sqlite3 synthetic.db < integrations/fixtures/erp-wms-mes.sql
integrations/target/debug/vellum-integrations submit-sqlite \
  --mapping carton-lookup.v1.json \
  --query integrations/fixtures/carton-lookup.sql \
  --param carton_id=CARTON-0042 synthetic.db
```

Use [the example mapping](fixtures/carton-lookup.mapping.json) with an
approved revision whose variables match the joined record. The fixture
mapping's revision ID is a placeholder. The query joins the item master,
carton and work order, retaining `000042` as text and projecting two units
at 125 grams each as a 250-gram total. Pass an empty `carton_id` to read the
fixture's full ordered batch; missing joined values remain visible as per-row
errors. For retried runs, retain the exact input snapshot and query in addition
to the mapping. The test database is an actual SQLite database; the three
upstream systems and the deployed label revision are represented by fixtures.

The Linux and Windows archives include the [ERP item](../examples/erp-item.vellum)
and [MES work-order](../examples/mes-order.vellum) labels. Their JSON workflows
and SQL queries are in `integrations/fixtures/` under the same base names.

For the walkthrough, open `integrations/examples/enterprise-f04.md` in the
Vellum source checkout at the release tag. Run its commands from that checkout's
root: the lookup helper `integrations/examples/lookup_workflow.py` is source-only.
Both direct records and snapshot lookups retain per-item workflow reports for retry.

### Look up an approved view through ODBC or SQL Server OLE DB

On Linux, `submit-odbc` uses the installed unixODBC manager (`libodbc.so.2`)
and a deployment-owned, Unicode-capable named DSN. Give that DSN a
read-only, SELECT-only database principal. Store connection settings and
authentication with the DSN; the client accepts a name, without a connection
string or password. Enable the driver's read-only DSN setting as well; the
client requires the connected data source to report read-only access.

```sh
vellum-integrations submit-odbc --dsn ApprovedCartonView \
  --mapping carton-lookup.v1.json --view fulfillment.carton_lookup \
  --key-column carton_id --key CARTON-0042 > carton-results.jsonl
```

Define the authorized joins, formulas and validation rules in the view. The
client issues a fixed `SELECT … FROM view WHERE key_column = ?` and
binds the key as Unicode text. It compares each selected lookup key again
as exact text before admission. The command only accepts simple, unquoted
ASCII identifiers, with an optional schema qualifier for the view. The
result must name the mapping columns exactly; unused columns are ignored.
Define identifiers as character columns and numeric and Boolean columns
using native SQL types. Native SQL `DATE` is accepted only by a date
binding; ISO `YYYY-MM-DD` text also works with a date binding.

One lookup reads at most 1024 rows, 128 columns and 16 MiB of text in a read
transaction before beginning job submission. A missing key, unavailable
driver, connection failure or incomplete result is a command failure (exit
`1`); no jobs are posted for that lookup. Invalid rows, including duplicate
external item IDs in the same lookup, retain individual reports (exit `2`).
The row number is the ordinal in the returned result; the job key is derived
from the exact external item ID. After restoring the driver or database
connection, retry the same key, view, mapping and service actor. Already
admitted records replay under their original job IDs.

On native x64 Windows, the declared OLE DB profile is Microsoft OLE DB Driver
19 for SQL Server (`MSOLEDBSQL19`). An administrator provisions the provider
separately. Use Windows integrated authentication with a SELECT-only login,
a certificate-validated SQL Server TLS connection and an approved view.
Build the bridge in a Windows .NET Framework 4.8 developer shell, placing the
result next to `vellum-integrations.exe`:

```powershell
csc.exe /nologo /warnaserror /platform:x64 /r:System.Data.dll /r:System.Web.Extensions.dll /out:Vellum.OleDbBridge.exe (Get-Item -LiteralPath 'integrations\windows-bridge\OleDbBridge.cs').FullName
vellum-integrations.exe submit-oledb --server tcp:sql.example.test,1433 --catalog Warehouse --mapping carton-lookup.v1.json --view fulfillment.carton_lookup --key-column carton_id --key CARTON-0042
```

The OLE DB bridge pins the provider and refuses privileged or write-enabled
access on the selected view. Native Windows provider and failover
qualification requires a dedicated SQL Server test environment.

### Packaged Windows OLE DB F04 station

Use only a named, authorized x64 Windows engineering station with Python 3.10+,
.NET Framework 4.8, x64 `MSOLEDBSQL19`, and an already extracted, verified
Windows package. Point the runner at the extracted package root containing both
`vellum-integrations.exe` and `Vellum.OleDbBridge.exe`. Keep the pair together;
the production `submit-oledb` command locates its own adjacent bridge.

The station must already have a disposable SQL Server listening locally on
`tcp:localhost,1433` (no alias or redirection), with a trusted certificate
valid for `localhost`. The dedicated `VellumF04` catalog must expose
`f04.carton_lookup` as a view matching the UTF-8 SELECT in
[`fixtures/oledb-f04.sql`](fixtures/oledb-f04.sql). The view uses only
synthetic constants. Use an unprivileged Windows integrated identity with
SELECT on this view, no object or column writes and no owner, writer or
sysadmin membership. If prerequisites are missing, stop. The runner accepts
no credentials, SQL, server or Jobs endpoint and performs no provisioning.

From the matching source checkout on that station:

```powershell
py -3 integrations/tests/oledb_f04.py --windows-package 'C:\F04\extracted'
```

Each call has a 65-second deadline. The fixture checks an invalid view,
absent key, native date bound incorrectly as text, duplicate source rows,
typed carton submission and replay, and a mixed shift with missing ERP data,
quantities 0 and 11, and a valid Unicode carton. The latter replays under
its carton key. Four synthetic loopback Jobs requests must produce two
logical jobs. Save the output and exit status with the station name,
Windows, SQL Server and provider versions, and package identity. Only exit
0 with the packaged-provider success message counts for this client case.
This does not test failover, service admission or printing.

For Linux rehearsal only, run `python3 integrations/tests/oledb_f04.py
--linux-rehearsal /path/to/vellum-integrations`. SQLite runs the same
constant joins with text date/boolean bindings. This exercises the Jobs
assertions and Windows-only refusal, not the bridge or provider.

To run the opt-in PostgreSQL F04 contract, provide a task-owned scratch
directory and a local, authorized PostgreSQL Unicode ODBC driver library.
The runner creates a private Unix-socket-only PostgreSQL database and a
loopback jobs API fixture without altering host DSN registrations:

```sh
python3 integrations/tests/odbc_f04.py integrations/target/debug/vellum-integrations \
  --driver /path/to/psqlodbcw.so --scratch /path/to/private-fixtures
```

## Submit a scheduled HTTP export

Give the scheduler a complete CSV export endpoint and a private directory for
retained source snapshots. Inject the endpoint's bearer token, if required,
as `VELLUM_SOURCE_TOKEN`; the jobs API still uses the separate `VELLUM_TOKEN`.
The source endpoint must use HTTPS outside the local fixture. It may be set
through `VELLUM_SOURCE_URL` or passed as the command's final argument.

```sh
integrations/target/debug/vellum-integrations submit-http \
  --mapping wms-cartons.v1.json --snapshot intake/shift-42.csv > shift-42-results.jsonl
```

The job client downloads the export over a nonredirecting GET. The source
must return an uncompressed `200` response with one `Content-Length` of up
to 64 MiB; chunked responses are unsupported. It verifies the received byte
count and publishes the snapshot at the requested new path before submitting
any row. An incomplete response stops the run without a snapshot or job
request. An existing snapshot is preserved; use `submit-csv` with that
retained file, mapping and service actor for safe replay. Use the scheduler's
private intake directory and distinct snapshot path for each external batch.

## Admit an ordered production batch

For a service with production batches enabled, `submit-production batch.json`
submits one atomic batch of typed records. The manifest contains the stable
`source_id` UUID, immutable external `batch_id`, `tenant_id` UUID and `job`.
`job` carries the exact `revision_id`, `site_id` and `printer_id` plus the
`production` object:

- `counter_id` and `publication` pin the counter and the approved activation.
  Publication fields are `label_id`, `package_sha256`, `revision_number` and
  `activation`. The package SHA-256 is the lowercase digest of the approved
  package, not a render digest.
- `copies_per_serial` is a batch-wide positive count, defaulting to one.
  Each ordered `records` entry supplies a unique text `record_id`, a typed
  `data` object and optional `serial_count` (distinct serials, default one).
  Omit a count to use the default; explicit `null` is invalid.
  A batch can request up to 500 records and 2,000 total label instances.
  Record IDs must be nonblank, with at most 200 characters and no controls.
  Printer IDs use 1–64 ASCII letters, digits, dots, underscores or hyphens.
  The serialized job body must fit in 2 MiB, including JSON formatting.
- Supply the original `queue_sequence` for a printer configured for ordered
  work. Keep the manifest, list order, source UUID and same service actor
  when retrying. The CLI derives a separate UUIDv5 namespace for batch IDs so a batch
  cannot collide with a legacy single-item event from that source.

Invalid manifests are refused before a request; corrections are made to the
source batch as a whole. The service commits admission, allocations and
ordered instance receipts. A successful CLI result includes the `job_id`
and indicates whether it was a replay. Use `instances --tenant <tenant-id>
<job-id>` to read the committed instance IDs, source record IDs, exact serial
strings and copy numbers, and `status` for job-level handoff state.

The F07 source fixture helper `integrations/tests/f07_source.py` accepts a
published production manifest as `--template`, a typed record file as
`--data`, and two `--printer` IDs. It writes 20 ordered input manifests to a
new directory and requests 15,000 serials and 30,000 instances. It creates
source IDs and quantities only; the service allocates serials and records
actual delivery and reconciliation.

## Submit a scheduled local or SFTP export

Schedule one invocation per delivered CSV. The producer must close the
export and atomically rename it to its ready name on the same filesystem.
Schedule `submit-file` against that ready name; it does not discover or
follow files in a directory. For an SFTP export, the remote sender must
publish the ready name the same way.

```sh
vellum-integrations submit-file --mapping mapping.json \
  --snapshot retained/shift-42.csv ready/shift-42.csv
vellum-integrations submit-sftp --mapping mapping.json \
  --snapshot retained/shift-43.csv --user wms --host-sha256 "$SFTP_HOST_SHA256" \
  sftp://source.example/exports/shift-43.csv
```

For SFTP, install a `curl` build that supports SFTP and SHA-256 host-key
verification, provide a task-scoped SSH private-key file via `VELLUM_SFTP_KEY`
and configure the server key's base64 SHA-256 digest (with its trailing `=`).
The CLI uses the explicit key without interactive prompts, does not read a
curl config, and does not use an SSH agent or a proxy.

Both commands publish the complete CSV at a fresh private snapshot path
before starting job admission. A transfer error leaves no published snapshot.
The input is capped at 64 MiB. Use the existing `submit-csv` command with
the retained mapping, actor and snapshot to retry without contacting the
source. A scheduler should retain reports from exit code `2` for per-record
handling and retry `unconfirmed` items according to the recorded retry delay.

## Submit a SOAP export

Use a configured document/literal SOAP operation that exports a complete
batch. Supply the request envelope and the expected namespace and name of
the response operation. This profile supports SOAP 1.1 and 1.2 with one
operation in the Body, no SOAP Header, and one unqualified `<records>`
payload inside the response operation. Records use the same flat,
unqualified fields as `submit-xml`.

```sh
vellum-integrations submit-soap --mapping mapping.json --soap-version 1.2 \
  --action urn:example:export --request request.xml --snapshot retained/response.xml \
  --response-namespace urn:example:wms --response-element ExportResponse \
  https://source.example/soap
vellum-integrations submit-soap-snapshot --mapping mapping.json --soap-version 1.2 \
  --response-namespace urn:example:wms --response-element ExportResponse retained/response.xml
```

The fetch uses the same HTTPS, separate source bearer token and complete
response framing as `submit-http`, with a POST instead of a GET. Each run
sends the export request once. The raw response is retained at a fresh path,
and a fault, unexpected operation or malformed envelope stops all admission.
Only use a read-only export operation. Replay a retained envelope with
`submit-soap-snapshot`, the same mapping and the same service actor; the
source is not contacted again.

## Consume an MQTT work-order release

The manufacturing cell profile uses MQTT 3.1.1, a literal topic per cell
(for example `mes/cell-07/work-order-released`) and non-retained QoS 1
messages. Use an exclusive, persistent client ID per topic and mapping.
Enroll the consumer with one invocation before the publisher starts; the
broker must queue QoS 1 traffic for its disconnected session. Do not run two
invocations for the same client ID, reuse it for another topic, or use retained
publishes on this topic. The broker should cap packets at 72 KiB.

Each delivery is one flat UTF-8 JSON object up to 64 KiB. It carries
`work_order_id` (ASCII letters, digits, hyphens or underscores),
`sequence` (a positive JSON integer within signed 64-bit range, assigned by
the MES per work order), and `event_id` equal to `<work_order_id>:<sequence>`.
For example, the first release of work order `WO-0107` uses event ID
`WO-0107:1`. Keep that identity and payload identical on delivery retry.
Other fields are bound through the usual typed mapping. Set `item_key_column`
to `event_id`, keep the cell's `source_id` stable, and use the site's approved
revision and printer in the mapping. Sequences identify releases; the client
does not allocate, reorder or require gapless sequences.

```sh
vellum-integrations submit-mes-mqtt --broker mqtts://broker.example:8883 \
  --ca mes-ca.pem --client-id vellum-cell-07 --topic mes/cell-07/work-order-released \
  --mapping cell-07.v1.json --archive retained/mes --wait-seconds 5
```

Use the broker's trusted PEM CA, and if it requires a username, supply
`--user` and inject `VELLUM_MQTT_PASSWORD` separately from the jobs bearer.
Cleartext `mqtt://` is restricted to loopback IPs. Each invocation waits at
most the specified delivery window (1–30 seconds) after connection and
subscription, then submits at most one item. An idle receive exits `0` with no
output. The private archive must exist. The client syncs the exact event,
mapping and delivery metadata before submission. It retains the item report
before acknowledging an admission, a terminal service rejection or an invalid
item. `unconfirmed` is left unacknowledged and returns `2`; the scheduler
should respect the reported retry delay and retry with the same actor, mapping
and persistent MQTT session. Setup, broker, archive and report I/O failures
return `1`. Use bounded scheduler retries and surface any outstanding
deliveries to the operator.

To replay a retained delivery without contacting the broker, use
`replay-mes-event --report retained/replay.json retained/mes/mes-…`.
It reuses the archived mapping and refuses to overwrite the original or replay
report path. The job service owns idempotency and dispatch.

The loopback Mosquitto contract uses synthetic manufacturing orders and a
stand-in jobs API. It exercises MQTT delivery, durable per-item outcomes and
the client wire contract; it does not qualify a plant broker or actual jobs
service/print output.

## Run the local contract fixture

```sh
cargo build --locked --manifest-path integrations/Cargo.toml
python3 integrations/tests/wms_contract.py integrations/target/debug/vellum-integrations
```

This starts one disposable loopback HTTP fixture with the documented API and
runs the real CLI against it. It covers the handoff of a leading-zero SSCC as
typed text, error isolation, repeat submission, lost responses, throttling,
corrected records, conflicts and rollback. The fixture's capture status and
digest are synthetic responses; these tests do not render or contact a printer.
The first input row maps to the repository's `examples/carton-data.json`
for use with the service's independent 203 dpi capture test.

Set `VELLUM_TEST_SFTP=1` for the opt-in SFTP case on Linux with OpenSSH and a
matching `curl`. The test starts its own loopback server with generated keys,
checks that missing, oversized and wrong-host-key transfers admit nothing,
and replays the retained CSV after the server stops.

In a checkout that also contains the service's disposable runner, use its
fixture hook to admit those same records through the real service:

```sh
VELLUM_INTEGRATIONS_BIN="$PWD/integrations/target/debug/vellum-integrations" \
  VELLUM_FIXTURE_HOOK="$PWD/integrations/tests/wms_contract.py" \
  bash service/scripts/test-local.sh -j 2
```

The hook uses the publication and credentials issued by the runner for that
invocation. It verifies replay and the reference render digest by querying the
jobs API. It does not claim jobs or produce device output.

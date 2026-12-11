# Vellum production integrations

`vellum-integrations` is a CLI and Rust SDK for mapping upstream records to
an exact Vellum revision and submitting them through the jobs API. It shares
Vellum's typed `ir::Record` and never sends print streams to devices.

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

## Ingest JSON Lines or join database records

Use `submit-json-lines --mapping mapping.json events.jsonl` for flat JSON
objects, one per line. Use `-` for standard input. Each object can contain
strings, signed integers, decimals or booleans. A mapping accepts native
numeric and Boolean values when their types match. Item IDs and label text
fields require strings; dates use strings in `YYYY-MM-DD` form. A missing
mapped value, duplicate JSON key or malformed line is reported without
stopping later lines. Archive delivered events before reading them from
standard input if the upstream sender cannot replay them. The command
does not subscribe to or settle deliveries with a message broker.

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
  A batch can request up to 500 records and 2,000 total label instances.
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

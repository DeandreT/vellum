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

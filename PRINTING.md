# Managed printing

`vellum print --route` compiles a local template or revision package and submits
it to a named route. It needs no account, server or agent. Use the same
`--job-id` and journal for a retry of the same logical operation; Vellum then
returns the existing result without contacting the destination. A second
intentional submission needs a new job ID. `--dry-run` and the original
`--tcp` remain available.

Durable managed submission and agent journaling are available on Linux
(ordinary and prepared journals) and on Windows with the preallocated
[prepared storage](#prepared-diagnostic-storage) profile (`agent prepare-local`,
`agent init --prepared-ledger`, `print --route --prepared`, `agent run`, and
`agent reconcile`). Ordinary non-prepared journals and `capture_file` routes
still refuse before dispatch on Windows because they require durable directory
publication. Compilation, dry-run, the original `--tcp`, and read-only agent
commands are unaffected.

## Configure a route

Keep the route file and the journal directory writable only by the local
operator or agent account. Routes are case-sensitive IDs. Each pins one payload
format independently of the transport. For a file-only check, first create a
private capture directory, then save `routes.json`:

```json
{
  "carton-capture": {
    "format": "zpl",
    "destination": {"type": "capture_file", "directory": "/absolute/path/to/capture"}
  }
}
```

```sh
vellum print examples/carton-4x6.vellum --data examples/carton-data.json \
  --route carton-capture --routes routes.json \
  --journal local-print.jsonl --job-id carton-0042
vellum agent status --journal local-print.jsonl --job-id carton-0042
```

The configured `capture_file` route creates `<job-id>.print` without
overwriting an existing file. The reference carton capture is 544 bytes
with SHA-256 `c1a4c094c537d80ac46ba6624a174f3c8d501fe665a63eafcd2ea8a6411f7ed2`.

| Destination type | Fields | Payload and handoff |
| --- | --- | --- |
| `capture_file` | Absolute `directory` | Exact bytes saved to a fixture file; no printer contacted. |
| `raw_tcp` | Explicit `address` such as `127.0.0.1:9100` | Thermal commands; local TCP write only. The address is a numeric IP and port. |
| `windows_raw` | Exact Windows spooler `queue` display name | Thermal commands submitted in native RAW mode, to an installed or connected Windows queue. USB and other queue links are determined by Windows. |
| `windows_driver` | Exact `queue`, `dpi`, `width_mm`, `height_mm` | One matching 8-bit grayscale PNG handed to the Windows driver, with raster dots kept at the driver's resolution. |
| `usb_device` | Absolute `path` resolving to a Linux `/dev/usb/lpN` | Thermal commands through the OS USB printer device; local device write only. |
| `cups_raw` | `server`, `queue`, `tls` | One copy, raw mode. Use only a queue configured for the exact thermal language. |
| `cups_driver` | `server`, `queue`, `tls` | One copy, PDF passed to the configured queue for processing. Use the queue's explicit stock, scale and finishing settings. |

Set the CUPS `server` to a local Unix socket, a numeric loopback address with
a port, or a configured CUPS server name with `tls: true`. On Linux,
non-TLS submissions use `lp`. TLS submissions and queue commands use `curl`.
IPPS uses HTTPS to the configured server, checks the server certificate against
curl's trust store (or the operator's `CURL_CA_BUNDLE`), and does not fall back
to HTTP. For protected IPPS queues, `VELLUM_CUPS_NETRC` can name a private curl
netrc file for HTTP Basic credentials. The CUPS queue can use IPP/IPPS or USB as its
downstream backend; it is the queue configuration that determines this link
and its trust policy. RAW and driver queues have distinct format checks.
The journal retains the queue job ID on acceptance. A queue ID says that
the queue accepted the submission; it says nothing about device completion,
paper count, alignment, barcode data or RFID.
The OS spooler and its downstream backend have their own retry policies.
Qualify that policy for the station before relying on operator-only resend.

### Inspect and control a Linux queue

```sh
vellum queue discover --server cups.example.test:631 --tls
vellum queue status --routes routes.json --route carton
vellum queue validate --routes routes.json --route carton
vellum queue job --journal local-print.jsonl --job-id carton-0042
vellum queue cancel --journal local-print.jsonl --job-id carton-0042
```

Discovery asks only the named CUPS server for the queues it lists for the
current caller. Status includes advertised media, resolutions and document
formats when the queue provides them. Validation checks the one-copy ticket
without sending a document. A valid ticket does not grant access to submit.
The server authorizes both submission and cancellation.

Job lookup and cancellation use the server, queue and spool ID from the
journal, and check the live queue and job title first. New job titles include
a unique submission ID so a reused spool number cannot authorize cancellation
of a different job. Older records can still be inspected; they cannot be used
to cancel. A confirmed cancellation does not update the original handoff
record or prove that no paper came out.
If a request fails after sending, check the job state before taking further
action.

## Run a connected site agent

For a persistent Linux service, see the [systemd site-agent profile](deploy/site-agent/README.md).

Start one agent journal per service enrollment on a local filesystem. Retain
it across reinstall, restart and credential rotation. The agent connects
outbound only using `curl`. On Linux it defaults to the trusted `PATH`;
use `--curl-path` to select an absolute executable explicitly. Keep the
credential file and client key private. In a production-shaped configuration,
use the service's HTTPS origin, a client certificate/key and a bearer
credential belonging to the same enrolled agent.
For read-only HTTPS from Windows, set `--curl-path` to the absolute path of
a trusted OpenSSL `curl.exe`, for example `C:\Tools\curl-openssl\bin\curl.exe`.
Vellum checks that same executable's TLS backend before use. The default
Windows Schannel build does not accept this profile's separate PEM
certificate and key.

```sh
vellum agent init --journal site-a.jsonl --endpoint https://agent.example.test \
  --agent-id site-a --token-file /private/agent-token \
  --cert /private/client-cert.pem --key /private/client-key.pem
vellum agent run --journal site-a.jsonl --routes routes.json \
  --endpoint https://agent.example.test --agent-id site-a \
  --token-file /private/agent-token --cert /private/client-cert.pem \
  --key /private/client-key.pem
```

`--once` processes one claim or retries one pending receipt and exits. The
loopback test flag `--allow-insecure-loopback` permits only a literal loopback
HTTP origin with a port; use a disposable test credential there. A service
printer ID selects a local route by name. The service cannot supply a printer
address, serial port, USB path or command. The agent checks the claimed format,
length and SHA-256 before opening a destination.

If a claim response is lost, the agent asks again with the same journaled claim
key. If the outbound receipt acknowledgement is lost, it sends the same
receipt again. Before handing off any bytes, the agent durably records the
attempt. On restart, an attempt with no recorded outcome becomes `uncertain`
and is reported without another submission. `agent unresolved` queries
server-side grants without permitting output; `agent init` refuses to create a
replacement journal while a grant is unresolved. The connected agent does not
issue new offline grants.

### Prepared offline prints

On Linux, before disconnecting, prepare the exact order through the
offline service API.
Save its returned request selection and stage it into the existing enrolled
agent journal. Use the same connection arguments as `agent run`, including its
endpoint and local agent ID:

```sh
vellum agent offline stage --journal site-a.jsonl --routes routes.json \
  --request prepared-order.json --endpoint https://agent.example.test \
  --agent-id site-a --token-file /private/agent-token \
  --cert /private/client-cert.pem --key /private/client-key.pem
vellum agent offline print --journal site-a.jsonl --routes routes.json \
  --request prepared-order.json
vellum agent offline sync --journal site-a.jsonl \
  --endpoint https://agent.example.test --agent-id site-a \
  --token-file /private/agent-token --cert /private/client-cert.pem \
  --key /private/client-key.pem
```

Offline print requires the same enrollment journal, selected order, and local
route configuration. The station clock determines admission; keep it accurate
and managed by the station administrator. Keep the journal under the enrolled
agent's private control and never run a copied or rolled-back journal. A
different site or replacement journal cannot take over a staged job.

Use the configured ZPL route for the approved 203 dpi stock. Offline print
uses the exact staged bytes, not a new thermal profile or asset download.
For a paired journal use `capture_ledger` instead of `capture_file` for
diagnostics. Keep the pair together. An older agent without the offline
events cannot resume a journal after staging. Stop the connected loop before
staging and run `offline sync` with the same enrollment after reconnect,
before restarting the loop. The connected loop does not relay offline receipts.

Fresh work outside the approved scope or validity window never reaches the
route. Repeating an already consumed order returns its journal history without
another submission. An interrupted handoff remains uncertain. Run `sync` after
reconnect to deliver the original outcome without fetching or sending printer
bytes again.

#### Restricted local selection (Linux, opt in)

For a station where operators must not have journal access, use a local
Unix stream socket with one connection per request. The station administrator
controls the socket and its parent directory. Grant connect access only to the
operator group allowed to select **every** order on that socket. Keep the
journal, routes, agent credentials and original staged selection files private
to the agent. Give the operator only the socket location and authorized job IDs.

Configure the local socket supervisor to run this fixed command as the
unprivileged enrolled agent for each accepted connection:

```sh
/usr/local/bin/vellum agent offline handoff \
  --journal /var/lib/vellum-agent/journal.jsonl \
  --routes /etc/vellum-agent/routes.json \
  --allow /var/lib/vellum-agent/orders/carton-42.json
```

Repeat `--allow` for each approved selection. For systemd socket activation use
`Accept=yes`, `SocketMode=0660`, an appropriate `SocketGroup`, and an instance
service with `StandardInput=socket`, `StandardOutput=socket`, and
`StandardError=journal`. Bound the connection lifetime and concurrency.
Keep all arguments, the environment and the executable under administrator
control. A socket user cannot supply a path, route, command or print data.
Use this offline profile while the online agent loop is stopped; serialize
journal access with staging, scheduled work and sync.

The operator requests one job by its prepared UUID:

```sh
vellum agent offline select --socket /run/vellum/operator.sock --job-id <job-uuid>
```

The client sends one 16-byte UUID and closes its write side. A single byte
`0x01` confirms a submitted result, including an exact replay. No other result
confirms output. If confirmation is lost, check the original job with the
agent; never create replacement work to recover a reply. The service audit
records the connected preparer and enrolled agent, not a separate local human.

For unattended work, have the existing scheduler run `agent offline print`
as the agent with fixed journal, routes and its own staged `--request` file.
Keep scheduled-only selections off the operator allowlist. Both paths use
the same expiry, profile, durable submission and `agent offline sync` rules.

### Check Linux agent rollback

Use two distinct verified test binaries, Python 3, curl and a private scratch
directory. The check creates disposable journals and a loopback capture peer.
It never takes an existing site journal as input.

```sh
python3 scripts/check-agent-upgrade.py "$OLD" "$NEW" --scratch "$SCRATCH" --boundary connected
```

All modes exercise ordinary connected v1 receipt replay in both directions,
a lost claim response and an injected partial terminal record. Roll back the
binary only, retaining the current journal and enrollment. A stored START
without an outcome must remain uncertain, never an instruction to send again.

Choose `prepared` instead of `connected` when only the newer reader supports
the v2 capture ledger. Choose `offline` when both readers support prepared
storage but only the newer reader understands offline events. Even a v1
journal containing these events requires an offline-aware reader. Both
boundary checks require refusal without modification, followed by recovery
with the capable binary and original state, including the matching ledger
where configured. Never discard events or reinitialize a pair to downgrade.

### Reconcile an uncertain handoff

Inspect the local entry before resolving a handoff. Check the specific queue
or device using the stored destination, queue ID when present, and job ID. Use
physical counts or independently retained device records when needed.
A read-only `agent status` can show a started attempt with `outcome: null`;
after a stopped process, this is a possible handoff awaiting recovery.

```sh
vellum agent reconcile --journal site-a.jsonl --job-id <job-uuid> \
  --disposition confirmed-output --note 'Count and station evidence recorded'
```

`confirmed-no-output` and `unresolved` are also available. Recording a local
finding preserves the original outcome and does not change the cloud receipt
or authorize a reprint.

### Prepared diagnostic storage

The prepared profile uses an existing journal and an existing append-only
capture ledger. The preparation command pairs these files by an identifier.
Prepare only newly allocated empty files in a private directory; retain both
files together. Start commands never create or replace a prepared history.
On Windows, use this prepared profile for local `print --route --prepared`
and connected `agent` journaling.

```sh
store=$(mktemp -d)
: > "$store/journal.jsonl"
: > "$store/capture.bin"
vellum agent prepare-local --journal "$store/journal.jsonl" --ledger "$store/capture.bin"
```

Use `--prepared --journal "$store/journal.jsonl"` with local `print --route`.
To prepare a site journal instead, use `agent init` with the established
connection arguments and `--prepared-ledger /absolute/path/to/capture.bin`.
Point the fixture printer at `{"format":"zpl","destination":{"type":"capture_ledger"}}`.
The original `capture_file` route keeps its per-job files and is available
with the ordinary journal profile.

The agent syncs the journal's attempt before it appends a marker for that job.
For a capture it appends the exact payload with the marker, then syncs the
ledger before recording the result. The resulting offset, length and digest
must resolve to that specific journal and attempt before replaying a capture
receipt or exporting the stored bytes:

```sh
vellum agent export-capture --journal "$store/journal.jsonl" --job-id <job-id> > carton.zpl
```

A surviving append without its terminal result is held uncertain, even if its
bytes match a prior capture. Retain orphaned bytes for recovery evidence;
they are not a receipt. An absent, mismatched or truncated pair blocks further
output. Read-only inspection does not repair or rewrite either file.

## Device profile qualification

Freeze an approved station and synthetic input before sending a label. Use
the carton above as the logistics reference. A capture test runs without
devices: `python3 scripts/check-managed-print.py /path/to/vellum`.
Add `--cups` on Linux to exercise `lp` against a loopback IPP capture responder;
that fixture measures client submission, not CUPS daemon or driver behavior.
`python3 scripts/check-private-cups.py /path/to/vellum --cupsd /path/to/cupsd
--scratch /private/fixture` checks a disposable, unprivileged CUPS 2.4 daemon
with the installed `socket` backend. It retains both journal IDs and bytes
received by a loopback sink, including IPPS and the exact 544-byte carton.

| Profile | Freeze before test | Run and record |
| --- | --- | --- |
| Logistics, thermal | Model/firmware, Windows USB queue RAW versus driver or Linux CUPS/IPP(S), direct/transfer stock and ribbon lot, 203 dpi, gap sensor, expected SSCC | Print the carton and check the exact count and dimensions. Independently decode the GS1-128 value and compare its readable text. Measure registration across repeated feeds; document the permitted tolerance. |
| Retail, lab/item and asset labels | Model/firmware, native or raster format, 300/600 dpi as required, continuous/black mark/preprinted stock, intended symbol and quiet zones | Count, measure offsets and rotation, inspect edge/quiet-zone clipping, and independently decode each expected value. Record stock and DPI separately. |
| Finishing and sheet media | Queue/driver settings, declared cut/peel/rewind or sheet size and used positions | Compare expected cut/peel counts, liner take-up and registration. For multi-up sheets, compare physical output at each selected position and leave used cells empty. |
| Barcode quality | Symbol, target grade, aperture, illumination, and calibrated verifier with calibration date | Retain independent decode and a verifier report against the declared grade threshold. Keep scanner results separate from grade evidence. |
| RFID | Encoder model/firmware, inlay/lot, antenna settings, reader/profile, per-item expected EPC and visible identifier | Read back with the independent reader, compare with the item and expected EPC, and verify adjacent, bad and interrupted tags are isolated without a successful outcome. |
| Interrupted delivery | Device/queue identity, controlled interruption point, stable job ID and expected count | Interrupt after possible output. Compare printer/queue evidence and retained labels, restart the agent, verify no second submission and record operator reconciliation. |

Retain exact artifact, OS/driver, route, device settings, media, independent
readback, physical measurements and failure evidence together for each tested
profile. A loopback capture, queue ID, emulator or compatibility build cannot
qualify a physical profile.

### Declare a thermal output profile

Use `--thermal-profile profile.json` with `vellum compile` or `vellum print` to
pin the language, DPI and rendering policy. The values must match `--format`
and `--dpi`. For example:

```json
{"format":"zpl","dpi":203,"output":{"mode":"native"}}
```

ZPL, EPL, TSPL and CPCL support `native` and `raster`. Native sends only
supported printer commands, using built-in fonts for text; it fails if the
label needs raster graphics. Raster sends a monochrome image in the declared
language and fails if the renderer lacks a required glyph. Omitting the profile
keeps the existing automatic behavior. Use a RAW route for these payloads.

ZPL also supports `zpl_recall` for layouts with static native elements, bound
ASCII text fields, and named, dot-matched resident graphics. Profiles can
select a resident TrueType font by name and SHA-256:

```json
{
  "format": "zpl",
  "dpi": 203,
  "output": {
    "mode": "zpl_recall",
    "form": "R:DOCK.ZPL",
    "graphics": {"logo-element": "R:LOGO.GRF"}
  }
}
```

Build the download bytes separately with `vellum thermal-provision
label.vellum --thermal-profile profile.json --output provision.zpl`. If the
profile declares `font: {"name":"E:LABEL.TTF","sha256":"…"}`, also pass the exact
TrueType file with `--font-file`. A custom font needs a glyph for every
printable ASCII character. The command emits the expected inventory as
JSON on stdout and does not contact a printer. Form and graphic names use
1–8 uppercase letters or digits. `R:` storage is volatile.

Provision only a declared station, then independently confirm its resident
objects and retain the station inventory. Pass that JSON as
`--resident-inventory` when compiling or printing a recall. Missing names and
mismatched versions fail before output. The expected font digest hashes the
TTF bytes, the graphic digest hashes the four-byte big-endian row stride
followed by packed rows, and the form digest hashes the generated `^DF` block.
The CLI compares the supplied inventory; it cannot read the station or detect
an unreported reset. Stored forms with variable barcodes are outside this
profile.

### Non-ZPL resident forms

Use the same `thermal-provision`, `compile` and managed `print` commands with
`output.mode: resident_recall` and an explicit `output.dialect`:

| Declared dialect | Offline download | Recall |
| --- | --- | --- |
| `tspl2_basic` (`--format tspl`) | `DOWNLOAD`/`EOP` BASIC in DRAM and optional monochrome BMP via a counted download. | Replace the dedicated same-stem `.DAT` in DRAM and `RUN` the BASIC form. `FREAD$` reads fixed byte widths without numeric conversion. |
| `epl2_page_mode` (`--format epl`) | `FS`/`FE` page-mode form with ordered `V` fields; optional 1-bit PCX via `GM`. | Set page dimensions, `FR` the form, supply `?` data lines, then `P1`. |
| `cpcl_format_file` (`--format cpcl`) | `! DF` text format with variable placeholders; 203-dpi layout with the CPCL `200 200` command header. | `! UF` with ordered CRLF data lines. This profile does not provision CPCL graphics or fonts. |

Declare one field width per bound text element ID (1–32 bytes; at most 12
fields). EPL2 requires a gap of 16–240 dots at 203 dpi or 18–240 dots at
300 dpi. Specify zero only for continuous media.
Values must match exactly and use ASCII letters, digits, spaces, `.`,
`-` or `_`, without outer spaces. The layout determines field order. Only
built-in fonts are supported in these profiles; barcodes and unsupported
elements fail rather than switching to raster. TSPL2 and EPL2 may map
dot-matched raster elements to distinct, named monochrome assets. Use uppercase
alphanumeric names of 1–8 characters (with `.BAS`, `.BMP` or `.FMT` when required).

For this software sample, see the [resident form inputs](examples/print-qualification/README.md#resident-thermal-fixtures).
Inventory hashes pin the exact generated form block and each graphic file. Use
fresh, dedicated object names when preparing another version; EPL `FS` does
not replace an existing form, and provisioning a graphic clears only its exact
name with `GK` before `GM`. TSPL2 requires BASIC `RUN`, file I/O and `PUTBMP`
support and a serially processed raw stream dedicated to this form so two
recalls cannot share the `.DAT` slot concurrently. Its assets are volatile.
Verify those capabilities and the object inventory on the named firmware
before release; these bytes are not a device receipt.

Command references: the [TSC TSPL/TSPL2 manual](https://fs.tscprinters.com/system/files/31-0000001-00_tspl_tspl2_programming_3_0.pdf)
(DOWNLOAD, EOP, KILL, RUN, FREAD$, PUTBMP), the
[Zebra EPL guide](https://www.zebra.com/content/dam/support-dam/en/documentation/unrestricted/guide/software/epl2-pm-en.pdf)
(FS, FE, V, FR, ?, GM, GG), and the
[Zebra CPCL manual](https://www.zebra.com/content/dam/support-dam/en/documentation/unrestricted/guide/software/cpcl-pm-en.pdf)
(Define Format and Use Format).

Run `scripts/check-thermal-profiles.py` against a built CLI and an approved test
TTF to retain four-language payloads, provisioning files and recall captures.
Use [F08](qualification/FIXTURES.md#f08--hardware-station-and-physical-evidence)
to confirm the commands, object readback, media and physical output on each
supported firmware.

### Request ZPL II media handling

Add `media` to the same thermal profile for native or raster ZPL jobs. Name
the station device, list the `supported` sensor/finishing pairs for its
installed options and stock, and choose one `request` from that list. For
example, compile the reference carton using the
[F08 software profile](examples/print-qualification/carton-zpl-media-profile.json):

```sh
vellum compile examples/carton-4x6.vellum --data examples/carton-data.json \
  --format zpl --dpi 203 --output carton.zpl \
  --thermal-profile examples/print-qualification/carton-zpl-media-profile.json
```

| `media.request` field | Values and ZPL II commands |
| --- | --- |
| `sensor` | `continuous` (`^MNN`, requires zero template gap), `gap_web` (`^MNY`), `black_mark` (`^MNM,0`, mark at separation) |
| `finishing` | `tear_off` (`^MMT`), `cutter` (`^MMC`), `peel_off` (`^MMP`), `rewind` (`^MMR`) |

The compiler emits [media tracking][zpl-mn] and [print mode][zpl-mm] before the
label geometry. It refuses undeclared pairs, non-ZPL output and stored-form
profiles with a media request. Omit `media` to leave those settings out of the
payload. This selects settings that can persist on the printer; use only an
approved station whose installed options and settings permit the supplied
commands. The profile does not configure mark or gap calibration, detect
accessories, or confirm counts, registration, cutting, peeling or rewinding.

[zpl-mn]: https://docs.zebra.com/us/en/printers/software/zpl-pg/c-zpl-zpl-commands/r-zpl-mn.html
[zpl-mm]: https://docs.zebra.com/us/en/printers/software/zpl-pg/c-zpl-zpl-commands/r-zpl-mm.html

### Windows queues and inspection

Windows managed output uses the [prepared journal profile](#prepared-diagnostic-storage)
(`agent prepare-local` + `--prepared` for local CLI printing, or
`agent init --prepared-ledger` for a connected agent). To qualify RAW
submission, use an authorized Windows client and an unshared disposable RAW
queue whose Windows Local Port is an unused absolute capture filename. Run
`scripts/check-windows-raw.ps1 -Vellum <installed-vellum.exe> -Queue <queue-name> -CaptureFile <capture-path>`.
The fixture requires a nonzero spooler ID, checks the exact reference bytes
written by the local spooler, and verifies that a repeated logical job returns
the same ID. A queue-backed driver rendering path needs its own profile and
evidence; never submit PDF or PNG to `windows_raw`.

Windows spooler inspection can be used independently of managed output:

```powershell
vellum agent windows-queues
vellum agent windows-job --queue "Queue name from windows-queues" --spool-id 17
```

The first command lists the installed local and connected queues already known
to Windows. The second looks up one existing queue and exact spooler ID;
it refuses an unknown queue before opening it. The status flags, optional
status text, and page counters are the spooler's report. A completed or
removed spool job does not establish physical output, and a missing job
never authorizes another submission.

For a driver-rendered profile, set the Windows queue to the named stock,
resolution, and one copy. Select `format: "png"` and the `windows_driver`
destination in the route, and use `--format png --dpi <profile-dpi>` when
compiling for it. The raster dimensions and embedded resolution must match
the explicit route profile, and the queue's driver must report matching
stock and DPI. Marks outside the driver's printable area block the
submission. The returned Windows spooler job ID reports queue submission
only; confirm the stock, scaling, feed, and signal quality on the actual
station. This route shares the managed Windows publication gate.

# Managed printing

`vellum print --route` compiles a local template or revision package and submits
it to a named route. It needs no account, server or agent. Use the same
`--job-id` and journal for a retry of the same logical operation; Vellum then
returns the existing result without contacting the destination. A second
intentional submission needs a new job ID. `--dry-run` and the original
`--tcp` remain available.

Durable managed submission and agent journaling are available on Linux.
On Windows `print --route` and journal-writing agent commands refuse before
dispatch until durable namespace publication is supported. Compilation,
dry-run, the original `--tcp`, and read-only agent commands are unaffected.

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
| `cups_raw` | `server`, `queue`, `tls` | Linux `lp`, one copy, raw mode. Use only a queue configured for the exact thermal language. |
| `cups_driver` | `server`, `queue`, `tls` | Linux `lp`, one copy, PDF passed to the configured queue for processing. Use the queue's explicit stock, scale and finishing settings. |

Set the CUPS `server` to a local Unix socket, a numeric loopback address with
a port, or a configured CUPS server name with `tls: true`. TLS uses the CUPS
client's certificate policy. The CUPS queue can use IPP/IPPS or USB as its
downstream backend; it is the queue configuration that determines this link
and its trust policy. RAW and driver queues have distinct format checks.
The journal retains the queue job ID on acceptance. A queue ID says that
the queue accepted the submission; it says nothing about device completion,
paper count, alignment, barcode data or RFID.
The OS spooler and its downstream backend have their own retry policies.
Qualify that policy for the station before relying on operator-only resend.

## Run a connected site agent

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

## Device profile qualification

Freeze an approved station and synthetic input before sending a label. Use
the carton above as the logistics reference. A capture test runs without
devices: `python3 scripts/check-managed-print.py /path/to/vellum`.
Add `--cups` on Linux to exercise `lp` against a loopback IPP capture responder;
that fixture measures client submission, not CUPS daemon or driver behavior.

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

Managed Windows output remains disabled until durable journal and capture
publication are supported. To qualify RAW submission once it is enabled,
use an authorized Windows client and an unshared disposable RAW queue
whose Windows Local Port is an unused absolute capture filename. Run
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

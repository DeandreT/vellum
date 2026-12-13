# Native print station and scanner kiosk

Open the station through your site's signed-in launcher. Check the site and
destination. **Test capture** saves a test result; **Live** sends to a printer.
If either is wrong, stop and ask your supervisor to check the station.

1. Scan one order with an Enter suffix or type it exactly, including leading
   zeros, and press Enter. If unavailable, check the number and site.
2. Compare the published preview, revision and any assigned field labels
   with the order. Check the destination, 4 × 6 inch stock and one label.
   Choose **Different order** (Esc) to discard the preview.
3. Choose **I’ve checked the label** (F4), then **Capture test label** or
   **Send to printer** (F8). Enter alone never submits.
4. If a reply is missing, choose **Check existing job** (F5). Reopen as the
   same operator at the same station after interruption. Checking can finish
   the original submission. Never open a new request to resolve uncertainty.
   For held, blocked or uncertain output, involve a supervisor.
5. A capture is a test result. Acceptance alone does not confirm physical
   output; check the printer. Use **Next order** (F2) after checking the result.

Close the station before handing it to another operator. If access expires,
close it and sign in through the launcher again.

## Managed launch

Use `vellum-desktop --operator` for a window or `vellum-desktop --kiosk`
for fullscreen. Both enter the restricted workflow directly. Running without
arguments opens Studio. Enforce application and account restrictions in the OS
kiosk policy; fullscreen alone does not lock down the computer.

The site supplies a trusted launcher and a clean process environment. Launch a
fresh process per signed-in human, terminate it at sign-out or account change,
and write one UTF-8 JSON object (at most 32 KiB) through private standard input,
then close the pipe. Do not use command-line arguments, environment variables,
shell history, logs or a station file for the bearer. The launcher must bind
all of these properties together:

- `origin`: canonical HTTPS service origin without a trailing slash, path or
  user information. `tenant` and `site`: assigned UUIDs. `site_name`: readable site.
- `bearer`: current delegated `Jobs.Operate` access token for that service.
  The service checks the human's site assignment before recovery and each action.
- `printer_id`: exact service assignment. `destination_name`: readable station
  destination. `destination`: `capture` or `printer`. Verify the actual route
  during provisioning: lookup supplies the printer ID, **not** its output mode.
  Keep the mapping stable through reconciliation of any outstanding jobs.
- `recovery_directory`: absolute path to an existing, private, persistent local
  directory with exclusive access for the managed account. Keep it stable across
  sign-ins. Protect it against modification and do not clear it to unblock a
  request. The station locks a tenant/site/operator journal, checks the service
  and mode binding, and saves the key, request identifiers, publication proof
  and expected output fingerprint before submission. It stores no order text,
  form labels, preview or bearer. Once a receipt is saved, checks only read status.

The station uses the system HTTPS client (`/usr/bin/curl` on Linux or
`System32\curl.exe` on Windows) with direct connectivity and normal certificate
validation. It requires one assigned printer, one copy, 203 dpi ZPL and a
displayable published SVG. The native renderer needs a system monospace font
for text. Published 8-bit grayscale PNGs are decoded in memory and drawn at
their assigned position and rotation with pixelated scaling. Missing, unsupported
or undecodable images block review and submission. External image references
are never opened. The station never reads source
records, edits a label or connects directly to printer hardware.

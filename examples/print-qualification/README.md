# Physical print fixture inputs

These synthetic inputs extend [F08](../../qualification/FIXTURES.md#f08--hardware-station-and-physical-evidence).
The examples are for offline software checks; physical use requires an approved
station and test stock. Keep the artifact digest, exact route, printer and
firmware, driver version, media/ribbon/inlay lots, sensor, and finisher settings
with the result. Fix the tolerance, count, and scan or grade threshold before
printing.

## Stock, registration and finishing

Use [the reference carton](../carton-4x6.vellum) with
[carton-data.json](../carton-data.json). Its nominal dimensions are
101.6 × 152.4 mm. The expected raster bounds are 812 × 1218 dots at 203 dpi,
1200 × 1800 at 300 dpi, and 2400 × 3600 at 600 dpi. Physical dimensions and
registration still require measurement on each profile. The expected GS1-128
scan is AI `00`, SSCC `000123456789012343`.

For each authorized thermal direct or transfer profile, feed ten labels on the
declared roll, continuous, black-mark or preprinted stock. Count the outputs,
record horizontal/vertical registration on each label, and compare each scan
with the exact reference value. For cut or peel record ten complete operations
with no skipped or double label. For rewind retain the liner and compare the
recovered labels and their sequence. Use the [F03 sheet positions](../../qualification/FIXTURES.md#f03--geometry-international-text-and-stock)
for partial multi-up stock and confirm the two used cells remain unprinted.

Use a calibrated linear verifier for a printed GS1-128 grade; record aperture,
wavelength, calibration identity/date and the applicable grade threshold.
A scanner's decoded value is independent evidence of the data, not a grade.

## F08-RFID-SSCC96

[`carton-sscc96.json`](carton-sscc96.json) fixes the printed identifier and the
expected EPC bytes for three cartons. The [explicit EPC profile](carton-sscc96-profile.json)
identifies the label's GS1-128 element and ZPL resolution, the assumed
seven-digit company prefix, partition 5 and filter 2 under the
[GS1 EPC Tag Data Standard](https://ref.gs1.org/standards/tds/).

The version 1 `gen2_epc_payload` device profile produces a station handoff
artifact. `target.epc_hex` is exactly six Gen2 EPC payload words in most-significant
byte order (memory bank `01`, starting at word 2); it excludes CRC, PC and XPC.
The artifact embeds the unchanged ZPL as `label.zpl` and its SHA-256 as
`label.sha256`. The EPC comes from the selected barcode **after binding** the
label with the typed record. The barcode must contain just AI `(00)` with a
valid SSCC under the explicit company prefix. The artifact also freezes a
distinct control item, its encoded expectation, and the exact attempt ID.
The profile contains no device address, printer-specific commands or firmware
compatibility assertion.

### Run the offline software fixture

From the repository root, prepare a target and adjacent control using the
existing reference cases. These shell commands generate a **synthetic transcript**;
the observation values come from fixture constants rather than a scanner or reader.

```sh
set -eu
work=$(mktemp -d)
fixtures=examples/print-qualification
fixture=$fixtures/carton-sscc96.json
for scenario in match adjacent_control; do
  sscc=$(jq -er --arg scenario "$scenario" \
    '.scenarios[] | select(.case == $scenario) | .sscc' "$fixture")
  jq -e --arg sscc "$sscc" '.sscc.value = $sscc' examples/carton-data.json \
    > "$work/$scenario.json"
done
vellum rfid prepare examples/carton-4x6.vellum --data "$work/match.json" \
  --control-data "$work/adjacent_control.json" \
  --profile "$fixtures/carton-sscc96-profile.json" \
  --attempt-id f08-run-1 --target-item carton-A --control-item carton-B \
  --output "$work/artifact.json" > "$work/prepared.json"

jq --arg sha "$(jq -er .artifact_sha256 "$work/prepared.json")" '
  def observe($scenario; $item; $acquisition):
    .scenarios[] | select(.case == $scenario) |
    {item_id: $item, acquisition_id: $acquisition, isolated: true, complete: true,
     scan: ("]C100" + .sscc), epc_hex, tid_hex: null};
  {schema_version: 1, artifact_sha256: $sha, attempt_id: "f08-run-1",
   source: {kind: "synthetic", fixture: .fixture}, handoff: "complete",
   target_after: observe("match"; "carton-A"; "target-post"),
   control_before: observe("adjacent_control"; "carton-B"; "control-pre"),
   control_after: observe("adjacent_control"; "carton-B"; "control-post")}
' "$fixture" > "$work/observations.json"
vellum agent reconcile-rfid --artifact "$work/artifact.json" \
  --observations "$work/observations.json" --output "$work/readback.json"
```

This reports `synthetic_match`. The CLI regression tests also use all three
references and quarantine wrong items, a changed control, an adjacent EPC,
and incomplete or interrupted readback.

### Reconcile station records

`reconcile-rfid` compares local files; it never submits to a printer, reads a
device, edits the print journal, or authorizes a retry. Supply the artifact file
untouched and use its exact SHA-256 in the transcript. Use the same attempt
and item IDs in both files. `--target-tid` and `--control-tid` on `prepare` pin
the expected tag identity when a reader supplies a unique serialized TID.
EPCs and TIDs use contiguous hex, compared byte-wise regardless of case. The
scanner record is the exact AIM `]C1` identifier followed by wire data `00`
and the 18-digit SSCC, with no transport line terminator. Each phase needs a
distinct acquisition ID and its own isolated item scan and complete EPC read.

For supplied measured observations, set `source.kind` to `measured` and record
`station_id`, `encoder_id`, `encoder_firmware`, `reader_id`, `scanner_id`,
`inlay_model` and `inlay_lot`. Use a reader and scanner independently
identified from the encoder. `independent_readback_confirmed` means the supplied records
match; it does not authenticate their origin or qualify the hardware. The
receipt retains the original transcript bytes as a JSON string and their
SHA-256. `--journal PATH --job-id ID` optionally attaches a read-only raw print
receipt. For a connected-agent job, use its exact attempt UUID as the artifact
attempt ID; for a local managed job, use its job ID. The original format,
length and digest have to agree. A capture-file receipt can accompany a
synthetic run only. A queue acceptance, stream write, or file capture is
never a scan or an EPC read.

Use `handoff: "uncertain"`, `"interrupted"` or `"not_attempted"` when applicable;
omit unavailable phases or mark a partial observation `complete: false`.
Valid transcripts with failed checks produce a `quarantined` receipt and a
nonzero exit status, even if some bytes match. An unresolved raw journal
handoff also quarantines. Malformed inputs fail without producing a match.

### Physical qualification (approved station only)

1. Mark the physical target and adjacent control distinctly. Before the
   station operation, verify the control's printed GS1-128 scan and EPC against
   `adjacent_control`. Assign the `match` SSCC to the target, scan its label if
   already printed, and record its initial tag state with the target isolated.
   Pre-map each item's TID if the reader exposes one.
2. Keep the control tag beside the target during the operation. Afterward,
   isolate and read each marked item separately, pairing its complete EPC with
   its own printed scan. The target must hold the `match` pair and the control
   must retain its pre-operation SSCC and complete `adjacent_control` EPC.
   A scan of both tags together cannot establish this pairing.
3. Use a known bad target and repeat with an approved interruption at possible
   handoff using `bad_or_interrupted_target`. Do not treat the expected EPC
   as an expected success in either case. Record readback, matching TID when
   available, and the quarantine or reconciliation decision. An ambiguous
   write cannot authorize another automated submission.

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

## Retail, small item, manufacturing and postal jobs

| Fixture | Exact expected symbol and readable data | Nominal label size |
| --- | --- | --- |
| [Retail UPC-A](retail-upc-a.vellum), [record](retail-upc-a.json) | UPC-A `036000291452`, including the leading zero and check digit. Software decoders reporting the EAN-13 representation see `0036000291452`. | 50.8 × 50.8 mm |
| [Small item Data Matrix](small-item-datamatrix.vellum), [F02 records](../../qualification/fixtures/item-records.json) | Data Matrix ECC 200 `000042` or `000107`, without GS1 framing; the same text is visible beside the symbol. This compact sample reuses the F02 records. | 38.1 × 19.05 mm |
| [Manufacturing asset Code 39](manufacturing-asset-code39.vellum), [F02 records](../../qualification/fixtures/item-records.json) | Code 39 `ASSET-000042` or `ASSET-000107`; start and stop are not part of the displayed data. | 76.2 × 38.1 mm |
| [Postal Intelligent Mail](postal-imb.svg), [USPS-B-3200 Rev H, Appendix C, Example 4](https://postalpro.usps.com/node/2190) | 65 fixed bars encoding tracking `01234567094987654321` and routing `01234567891`. Readable line: `01 234 567094 987654321 01234 5678 91`. This is pre-encoded test artwork, without a runtime postal encoder. | 101.6 × 50.8 mm |

Compile one label per record. From the repository root, prepare output files
without selecting a print destination:

```sh
set -eu
work=$(mktemp -d)
fixtures=examples/print-qualification
records=qualification/fixtures/item-records.json
jq -e '.[0]' "$records" > "$work/000042.json"
jq -e '.[1]' "$records" > "$work/000107.json"
for dpi in 203 300 600; do
  for format in png zpl; do
    vellum compile "$fixtures/retail-upc-a.vellum" \
      --data "$fixtures/retail-upc-a.json" --dpi "$dpi" --format "$format" \
      --output "$work/retail-$dpi.$format"
    for item in 000042 000107; do
      for label in small-item-datamatrix manufacturing-asset-code39; do
        vellum compile "$fixtures/$label.vellum" --data "$work/$item.json" \
          --dpi "$dpi" --format "$format" --output "$work/$label-$item-$dpi.$format"
      done
    done
  done
done
vellum import "$fixtures/postal-imb.svg" --strict --output "$work/postal-imb.vellum"
vellum compile "$work/postal-imb.vellum" --format pdf --output "$work/postal-imb.pdf"
```

Decode the retail, small item and manufacturing PNGs with an independent
reader such as ZXing-C++. Compare the format, exact data and visible text
with the table. The expected PNG dimensions at 203, 300 and 600 dpi are
406 × 406, 600 × 600 and 1200 × 1200 for retail; 305 × 152, 450 × 225
and 900 × 450 for small items; and 609 × 305, 900 × 450 and 1800 × 900
for manufacturing assets.

Rasterize the postal PDF at 600 dpi and read the upper, middle and lower
tracks of each bar from left to right. Compare to the published Example 4
sequence (`A` ascender, `D` descender, `F` full, `T` tracker):

```text
AADTFFDFTDADTAADAATFDTDDAAADDTDTTDAFADADDDTFFFDDTTTADFAAADFTDAADA
```

The postal artwork uses nominal 0.508 mm bars, 22 bars per inch, 3.683 mm
full height and 1.27 mm tracker height. Use the PDF at actual size for
geometry; the test artwork conveys no mailing authorization or postal
equipment qualification.

### Station measurements

These inputs freeze software data and nominal geometry. Before using the
jobs physically, name the station, queue or device and firmware; assign each
required stock, print method, resolution, sensor and finishing variant under
F08; and approve the print count, registration tolerance and any minimum
grade. Measure and record the actual count, stock dimensions, registration,
scanned data and any required grade on that station. Software decodes and
dimensions do not provide those measurements or exclude variants.

## Resident thermal fixtures

Use [`resident-graphic.vellum`](resident-graphic.vellum) with the
[TSPL2 BASIC](resident-tspl2.json) or [EPL2 page-mode](resident-epl2.json)
profile. Use [`resident-text.vellum`](resident-text.vellum) with the
[CPCL format-file](resident-cpcl.json) profile. The two
[records](resident-records.json) contain `000042`/`01` and `000107`/`02`.
The 203-dpi layouts are 203 × 203 dots, with fields at `(16,24)` and `(16,48)`;
the TSPL2 and EPL2 graphic is an 8 × 2-dot mark at `(16,96)`.

For an offline example using TSPL2, run from the repository root with a
fresh, private work directory:

```sh
set -eu
work=$(mktemp -d)
fixtures=examples/print-qualification
vellum thermal-provision "$fixtures/resident-graphic.vellum" \
  --thermal-profile "$fixtures/resident-tspl2.json" \
  --output "$work/provision.tspl" > "$work/expected-inventory.json"
for index in 0 1; do
  jq -e --argjson index "$index" '.[$index]' "$fixtures/resident-records.json" \
    > "$work/$index.json"
  vellum compile "$fixtures/resident-graphic.vellum" --format tspl \
    --thermal-profile "$fixtures/resident-tspl2.json" \
    --resident-inventory "$work/expected-inventory.json" --data "$work/$index.json" \
    --output "$work/recall-$index.tspl"
done
```

The expected inventory is used here as a software test input. On a physical
station, use independently confirmed inventory and record the named firmware
and route. The existing [`check-thermal-profiles.py`](../../scripts/check-thermal-profiles.py)
fixture checks the download and recall bytes and captures both jobs for each
dialect without printing.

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

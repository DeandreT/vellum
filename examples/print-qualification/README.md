# Physical print fixture inputs

These synthetic inputs extend [F08](../../qualification/FIXTURES.md#f08--hardware-station-and-physical-evidence).
They are not device profiles or test results. Use them only on an approved
station with test stock. Keep the artifact digest, exact route, printer and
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
matching expected EPC bytes for an approved SSCC-96 carton station. The
seven-digit company prefix is a fixture assumption. Partition 5 and filter 2
use the [GS1 EPC Tag Data Standard](https://ref.gs1.org/standards/tds/).

From the repository root, use `jq` to prepare the three typed Vellum records
and compile the corresponding cartons:

```sh
work=$(mktemp -d) || exit 1
fixture=examples/print-qualification/carton-sscc96.json
for scenario in match adjacent_control bad_or_interrupted_target; do
  sscc=$(jq -er --arg scenario "$scenario" \
    '.scenarios[] | select(.case == $scenario) | .sscc' "$fixture") || exit 1
  jq -e --arg sscc "$sscc" '.sscc.value = $sscc' examples/carton-data.json \
    > "$work/$scenario.json" || exit 1
  vellum compile examples/carton-4x6.vellum --data "$work/$scenario.json" \
    --dpi 203 --format zpl --output "$work/$scenario.zpl" || exit 1
done
```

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

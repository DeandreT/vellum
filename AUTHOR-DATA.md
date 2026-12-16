# Typed author data

Define variables on the label and bind layers to those variables. Use
**Source field** for a direct value or **Binding expression (JSON)** for a
lookup, calculation, or formatted value. Both use the same expression model
as `vellum compile`. An expression on a text layer makes it a bound text
layer; an expression on a barcode supplies its value to the selected
symbology. Invalid JSON or an undeclared variable leaves the layer unchanged.

## Review fonts before opening a label

In Studio, choose **Open label** and select a `.btw` file. On the web, choose
**Review label**. Compare the original family, weight and style with the face
shown for each object. The short fingerprint distinguishes different versions
of the same font. Optional mapping JSON uses the original names under `fonts`
and `fields`.

- On desktop, choose an exact installed face, or use **Link a local font**.
  In a browser, select a local `.ttf` or `.otf` file. Studio checks the file
  itself, not just its name.
- To use a different family, check the proposed face and choose **Approve
  replacement**. For example, a bold upright request needs a bold upright
  face. Bundled Carlito is an option for regular and bold upright text.
  Review spacing with the longest values you expect to use.
- A font choice cannot resolve missing data, unsupported layout rules or
  symbols that require reviewed artwork. Resolve those separately. **Cancel**
  keeps your current draft.

Open the copy, check the preview and choose **Save label**. A linked font
is a reference, not an embedded font file. Selected files stay in memory
until the application closes or the tab reloads. If Studio cannot find the
same face when reopening a `.vpack` or `.vellum` file, select the original
font again. A changed file needs a new decision. For layouts that must be
checked against the source, reopen the original `.btw` and save a new copy.

## Preview and production

In the web studio, choose a typed JSON file in **Variable data**, then select
**Load preview data**. On desktop, enter its path in **Import label** and
select **Load typed JSON as preview data**. Loading replaces the current
draft's previous preview values and switches scalar edits to preview mode.
Changing a preview value affects preview, render and download.
The editable `.vellum` and revision `.vpack` retain the declared schema,
expressions and intentional scalar defaults. They never contain a loaded
lookup table or preview value. A failed record load leaves the previous
record in place. The desktop's direct thermal test send is available only
with no preview values loaded.

Compile production output with a separate approved revision and typed record:

```sh
vellum compile qualification/fixtures/author-carton.vellum \
  --data qualification/fixtures/author-carton-record.json \
  --format svg --output author-carton.svg
```

The [F04 label](qualification/fixtures/author-carton.vellum) and
[synthetic record](qualification/fixtures/author-carton-record.json) use
`CARTON-0042` to look up WMS data, its `000042` item to look up ERP data, and
the carton key to find the MES order. The label renders `Café`, `250 g`,
`WO-0107`, `2026-02-03`, and the validated SSCC. No source connection runs
during binding or rendering.

## Expression syntax

Each expression uses `{"kind": "...", "value": ...}`. Ordinary `field`,
`literal`, `concat`, `format` and `gs1` work as before.

- **Lookup:** declare the table variable as `lookup_table`. The record
  supplies a `lookup_table` value with `key`, `columns`, and `rows`, as in
  the F04 record. Each row must contain exactly the declared scalar columns.
  Keys must be nonempty unique text; `"000042"` and `"42"` are distinct.
  Rows retain source order. Tables may have up to 10,000 rows and 64 columns.
  A lookup supplies `table`, an expression for its text `key`, `column` and
  the expected `column_type`. Use a lookup as the key of another lookup to
  join tables. Missing rows, missing columns and incompatible types stop
  rendered output.
- **Integer formulas:** `integer` takes an integer literal. `arithmetic`
  takes `op` (`add`, `subtract`, or `multiply`), `left` and `right`.
  Operands must already be integers; text, decimals, and overflow are
  rejected. In a `format` chain, `integer_range` with `min` and `max`
  preserves an integer only when it's within the inclusive range. The
  F04 expression applies the allowed range `1..10` before multiplying
  the quantity by the weight.
- **Date masks:** use a `date_mask` filter with `mask` set to `YYYY-MM-DD`,
  `YYYYMMDD`, `DD/MM/YYYY`, or `YYMMDD`. Supply a valid typed Gregorian
  `date` in `YYYY-MM-DD` form. Formatting does not use local time or locale.
- **Check digits:** to calculate a GS1 mod-10 check digit, use the
  `gs1_check_digit` filter on a digit string without a check digit. To
  validate an existing SSCC, bind the complete value to GS1 AI `00`, as
  in the F04 label. Invalid digits, length or check digit stop rendering.

For example, this formula renders `250` when `weight_grams` is an integer
variable with value `125`:

```json
{"kind":"arithmetic","value":{"op":"multiply","left":{"kind":"field","value":"weight_grams"},"right":{"kind":"integer","value":2}}}
```

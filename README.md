# Vellum

Vellum is a standalone warehouse label template and rendering studio.
The **GPUI** desktop, **Leptos** web studio, and CLI use the same Rust templates,
bindings, barcodes and format compilers. They run without vendor runtimes or an
online rendering service.

See [Releases](RELEASING.md) for the prebuilt Linux and browser studios, the
Linux CLI, and how to verify the downloads.

The [installation and compatibility guide](PILOT.md) covers verified
downloads, the tested environments, the reference carton workflow, and
switching releases without changing your label files.

## Studio

Install a Rust toolchain and the `wasm32-unknown-unknown` target for the web
build. Check `Cargo.lock` for the `wasm-bindgen` version; Trunk uses that version
of the CLI. The web app is static. Serve it over HTTP rather than opening
`index.html` as a file.

```sh
cd crates/web
trunk build
python3 -m http.server --bind 127.0.0.1 --directory dist 8080
```

Open `http://127.0.0.1:8080/`. Browser Find searches the interface and actual
label text. Links can select a bundled template, layer, output, zoom and snap
state (for example `?template=bin&element=bin&output=svg&zoom=100&grid=on`).
Imported files, edits and binding values stay in the tab; download a `.vellum`
file or `.vpack` to keep a draft across sessions. Both studios retain edits to
the bundled samples and the latest imported draft when you switch between them.

On Linux, build the native studio with X11 or Wayland and Vulkan libraries.
On Windows x64, build with the Rust MSVC toolchain, Visual Studio C++ Build
Tools and the Windows SDK. The Windows desktop uses Direct3D 11 and
DirectWrite. For optimized Windows desktop builds, GPUI needs the SDK's
`fxc.exe`; set `GPUI_FXC_PATH` to the full path if it is not found.

```sh
cargo run -p desktop --bin vellum-desktop
```

The native studio accepts local paths in the import and export panels. To
send a thermal job over raw TCP, enter the printer's IP address or hostname
and optional port. See the [tested environments](PILOT.md#tested-release-environments)
for the scope of Windows qualification.

In either studio, choose **New label** and set its width and height in
millimetres or inches. Use **Add layer** to insert text, a Code 128 barcode, a
rectangle, line, or path. Select a layer to edit its position and dimensions in
millimetres. Drag the web preview's handles (or enable **Move**), drag the
desktop elements directly, or use the arrow keys to nudge a selected layer.
On desktop, press Enter to apply a property or DPI change.

In the Inspector, enter a canvas guide position in millimetres and choose
**Add X** (from the left) or **Add Y** (from the top). With **Snap** on, drag
a selection edge or center within 0.8 mm of the guide. Turn **Snap** off to
move freely while keeping the lines visible. Check the layer's **X (mm)** and
**Y (mm)**, then use **Clear guides** to remove the lines. Guides belong to
the current editing session only. The move is undoable and saved with the
label; guide lines are never saved or printed.

Choose **Add layer → Path** to draw an open path with straight segments.
Set its X, Y, width and height, then edit the numbered point coordinates in
millimetres from the path's top-left corner before rotation. **Points** accepts
2–16: increasing it divides the last segment, and decreasing it removes
interior points from the end. Resizing the frame scales the points with it.

Shift-click layers to select them together. The Inspector can align, group,
duplicate, rotate, and change the paint order of the selection. Click any
member to select its whole group. Use **Ungroup** before editing an individual
member's properties. Use **Group name** to rename the selected group. Align
centers or edges in either axis. Moves and layering changes can be undone and redone.
Use **Lock layers** to protect position, appearance, layer order and deletion.
Locked layers still render with the current data. You can unlock them or
duplicate them as editable copies.

Under **Variable data**, use **Add variable** to define a field. Use the **Text**
type for identifiers such as `000042`. In a text or Code 128 layer, set
**Source field** to that variable to show the same record value in both
objects. Enter the value under **Variable data**. **Draft defaults** change
the template revision; **Preview only** values change the rendered label
without changing the saved design. Rendered outputs use the current record.

To print a mark only on some labels, add a **Boolean** variable such as
`fragile`. Select a rectangle or text layer and enter `fragile` in **Show
layer when**. Try `true` with item `000042` and `false` with `000107` in
**Preview only**. The mark disappears without moving the bound barcode.
Select the conditional layer in the layer list to change its field or clear
the condition to show it on every label. A missing value without a default
or the wrong type blocks rendering. A boolean lookup expression also works
with a text field or literal key. **Show row when** is separate: clear the
layer condition before converting text to repeating rows. Use dynamic
output rather than a stored printer form for conditional labels.

Choose **Canonical .vellum** or **Revision package** in **Output** to save
an editable design with its saved defaults. Preview-only values are excluded.
Use **Import label** to reopen it. The current blank
draft, latest imported draft and sample drafts are kept separately while the
studio is open. Save the blank draft before starting another one.
See [Typed author data](AUTHOR-DATA.md) for lookup tables, formulas, and preview
records that stay out of saved revisions.

### Make labels from a local list

In **Quick Fill**, choose **Use a list**. Open a file up to 4 MiB with up to
4,096 data rows. Match each label field to a column, then step through the
preview. The label defines the type of each field. Keep IDs such as `000042`
as text and use `YYYY-MM-DD` for dates.

- **CSV or TSV:** Use UTF-8 and put unique column names in the first row.
- **XLSX:** Use one visible sheet with text headers. Paste values instead of
  formulas. Store IDs and dates as text rather than relying on cell formatting.
- **JSON:** Use an array of flat records, such as
  `[{"item_id":"000042","units":2}]`. Studio also accepts typed records
  such as `[{"item_id":{"type":"text","value":"000042"}}]`.
- **Flat XML:** Put each field directly inside its record, for example
  `<records><record><item_id>000042</item_id></record></records>`.

Column matches apply to the whole list. Correct a value in the working copy
to change just that row. Review all rows or select the ones you want, then
choose **Save PDF**. Each included row makes one page. The original file and
the label's saved values stay unchanged.

### Label stock

Use **Label stock** to change dimensions, orientation, gap, and the safe
rectangle. The margins are relative to the displayed orientation and snap
guides use its edges. For irregular cuts or preprinted artwork, set the safe
rectangle inside the usable area. The origin and signed offset translate all
artwork together without rewriting layer coordinates. These settings and the
feed description are saved with the label. Configure the printer sensor
and physical registration separately.

### Partial label sheets

Open **Sheet PDF** to set the sheet size, first cell's top-left origin, grid
size, and pitch in millimetres. Pitch is the distance between neighboring cell
origins. **Save preset** stores the grid with your editable design. Supply a
JSON array of typed records and, optionally, a one-based `row,column` start
cell and used cells such as `1,1; 2,2`. The export fills unused cells in row
order and starts at the top-left on the next page. The used cells and start
cell apply only to this export. Normal PDF output still renders one label.
If the records file exceeds 4 MiB or the sheet export reaches its size limit,
split the records into smaller batches or simplify the artwork.

Vellum 1.0.0 refuses editable designs containing a sheet preset. Keep the
original design. To make a single-label copy for 1.0.0, explicitly **Remove
preset** and save the resulting design under a different name.

### Front, back, and separator pages

Open **Batch PDF** with the front label active. Supply typed JSON records and
optionally an editable back design and leading separator on the same oriented
stock. The separator uses its own saved defaults. With a back design, export
places its page after each front and reserves a blank back for the separator.
Both faces use the current batch record and the fields declared by that face.
This controls page order in the PDF; physical duplex settings are separate.

In the Inspector, use **Copy** beside a text layer or table column's style and
**Apply** beside a compatible target. The copied style is available across
drafts in the same Studio session. OpenType styles carry their embedded fonts;
applying a style keeps the target binding, conditions, and physical layer
geometry.

### Operator carton test station

Open the built web app with `?mode=operator` on a loopback Vellum fixture.
Place the API's `{revision_id, sha256}` publication receipt for the packaged
example carton next to `index.html` as `operator-publication.json`. The digest
must match the published `.vpack` package, including its manifest. Serve the v1
job routes on the same origin through the fixture's authenticated operator
gateway; the web bundle and receipt contain no credentials.

Scan `SO-482613` to preview and submit one 203 dpi label to `carton-capture`.
Refreshing status reads the existing job. If submission was interrupted,
retry in the same tab: the tab keeps its request ID across reloads. The test
station uses a fixed synthetic tenant, order and capture printer.

Use `?mode=operator&profile=connected&tenant=<uuid>&site=<uuid>` for a
restricted browser print station. Substitute `profile=kiosk` for a keyboard
scanner that sends Enter, `profile=mobile` for a stacked touch layout, or
`profile=supplier` for a station opened by a supplier account at its assigned
site. Profiles change the interface, not access. Open the link through an
authenticated Vellum gateway; every profile uses the same service-side tenant
and site checks. The gateway must start a fresh station page on every operator
change, including a return to a previous account. Do not switch identities
inside an open page or restore the previous operator's page from history.

Before showing saved work, the station checks the signed-in operator with
the service. If that check fails, sign in and reload. The tab keeps requests
separately for each tenant, site and operator. Older requests without an
operator binding are never opened or sent; reconcile them with a supervisor.

When a publication includes a form, the station shows its ordered field labels
only alongside the visible proof. These labels are read-only and are not
included in the print request or saved recovery record.

Scan or enter an order, inspect its published proof, and confirm the returned
stock, allowed printer, and one-copy limit before submitting. A replay after
reload uses the same saved request and key. If a job ID was already returned,
refresh its status instead. When the service confirms that the lookup
expired or the publication changed, look up the order again.

For a managed Linux or Windows workstation, see the [native print station and scanner kiosk](crates/desktop/STATION.md).

## CLI

Build or install the `vellum` executable from `crates/cli`:

```sh
cargo install --path crates/cli --locked
vellum inspect examples/carton-4x6.vellum
vellum compile examples/carton-4x6.vellum --data examples/carton-data.json \
  --format zpl --dpi 203 --output carton.zpl
vellum package examples/carton-4x6.vellum --output carton.vpack
vellum print carton.vpack --data examples/carton-data.json --dry-run
```

In PowerShell, use `vellum.exe` and enter each command on one line.

### Inspect, preview and verify a draft

`vellum label` runs offline. Give each command the same JSON body you would
POST to the [review API](service/openapi.json), either in a file or on standard
input (`-`). No account, printer, site or publication is needed. From this
checkout, with `vellum` on `PATH`:

```sh
review=crates/label-review/fixtures
vellum label inspect "$review/inspect-badge.json"
vellum label preview "$review/preview-badge.json" --png badge.png > preview.json
vellum label verify "$review/verify-badge.json"
```

The [badge preview](crates/label-review/fixtures/preview-badge.json) binds `Zoë`
to `guest`. The default 203 dpi design PNG is 639 × 280 pixels. `--png` checks
the decoded length and SHA-256 before writing a new file; the JSON still contains
the image. A blocked preview returns diagnostics instead of image bytes. A ZPL
target gets its own compiled receipt and emission evidence, not a print stream.
The PNG shows the design, not how a particular printer interprets the commands.

The [verification suite](crates/label-review/fixtures/verify-badge.json)
intentionally exits **2**: the Unicode case passes, a missing name and a wrong
input type fail independently, and the last case still runs and passes. These
additional examples use `jq` to select one passing case, then show why matching
text alone is insufficient:

```sh
jq '.suite.cases |= .[:1]' "$review/verify-badge.json" | vellum label verify -
vellum label verify integrations/fixtures/label-review/verify-condition-only.json
```

In the second example, `guest` controls visibility but a literal supplies the
visible name. Even though both say “Sam”, the emitted-value check fails. Save
suites separately from designs so you can run the same expectations against a
correction. `provided` checks original input, `emitted` checks its actual output
channel, and `absent` requires enough evidence to rule out emission. For table
inputs, `provided` and `emitted` check each original row. `absent` checks the
selected scope once.

Exit **0** means ready, rendered or pass. **2** means blocked, fail or
inconclusive; the full report is still on stdout. **1** means invalid invocation,
request, capacity or I/O error. Only pass should clear a verification gate.
Keep the JSON, PNG and digests private. A passing report neither authorizes a
release nor qualifies a printer.

Use an inline `template`, verified `package`, explicit `thermal` ZPL source or
`translation`. A pinned `stored_version` requires the authenticated service.
See the [Rust client and wrapped thermal walkthrough](integrations/README.md#review-a-label-through-the-api)
for the same requests over HTTP, including a disabled detail that still renders
but fails both required seat checks.

Use portable designs for `vellum label`. A workstation font link records an
identity, not the font bytes. It blocks an inline preview (`linked_font`, exit
2) and makes a submitted package invalid (exit 1). Check local resources with
`vellum inspect FILE --preflight --json` and render on that workstation with
`vellum compile`. `vellum inspect FILE --report` shows migration details.

### Review a portable release

In either Studio, open **Inspector → Operator presentation**. Enter a title,
choose an existing variable, enter its display label and choose **Create
presentation**. Add fields in display order or use **Up** and **Down**.
Choose **Edit** to change a label or its variable, then **Update field**.
Use **Save title** for a title change alone. **Delete** removes a field;
**Remove presentation** removes the whole form without deleting variables.
Committed edits support undo and redo. Export the editable `.vellum` or
revision `.vpack` to keep the presentation and compare packages as below.

`vellum package` embeds the label’s raster pixels, vector paths and font files.
To include an ordered, read-only operator form, pass a JSON file such as
`{"title":"Confirm carton","fields":[{"variable":"order","label":"Order number"}]}`.
It can name only distinct variables already on the label. It cannot supply
values, select a site or printer, or set a quantity. The form becomes part of
the editable label inside the package; no companion file is needed to reopen it.

```sh
vellum package carton.vpack --operator-form form.json -o candidate.vpack
vellum review candidate.vpack --against carton.vpack
vellum review retained.vpack --expected-sha256 "$RECORDED_PACKAGE_SHA256"
```

Before approving, compare the reported **package SHA-256** with the controlled
revision, not the inner `template_sha256`. Review shows the old and new forms,
their content digests, artwork and font revisions, and changed label fields and
layers. For a controlled comparison supply `--expected-sha256` for the candidate
and `--against-sha256` for the earlier package. Supply the retained package bytes and their original recorded digest
for a historical check. A match verifies content; it does not authenticate an
approver or authorize printing a withdrawn revision.

Form-bearing packages use version 2, require the entire declared font chain,
and are limited to 2 MiB including the package envelope. Allow room for the
other fields in a controlled submission, which has its own 2 MiB request limit.
Repackaging preserves the embedded form unless explicitly replaced. Labels
without a form retain the version 1 encoding and fallback behavior.

### Rendering and importing

`compile` also supports `epl`, `tspl`, `cpcl`, `svg`, `html`, `pdf`, and `png`.
`print --tcp HOST[:PORT]` submits a compiled thermal payload (port 9100 by
default); its receipt confirms a local stream write. `print --dry-run` reports the
payload's byte count and SHA-256 without sending it.
For configured queues, durable local submission and connected site agents, see
[Managed printing](PRINTING.md).
For SSCC-96 cartons, use [`vellum rfid prepare` and `vellum agent reconcile-rfid`](examples/print-qualification/README.md#f08-rfid-sscc96)
to prepare an EPC payload from a bound label and compare independently supplied
item observations offline.
`inspect` and `import` accept both thermal source and vendor layout files;
`import --strict` refuses any import with unsupported-feature diagnostics.
Output files are written atomically without overwriting existing files.

Use `vellum inspect input --report` to see the recovered objects, their field
references, and losses before converting. An editable layout can retain field
bindings. A rendered capture can reconstruct objects or recover placed
artwork, but has no live binding unless you supply an explicit token map.

For SVG with linked images, pass `--asset-map assets.json` to `inspect`,
`import`, or `import-batch`. Each key is the exact SVG image reference, and
its value is a local PNG path relative to the map file. The drawing's
references are never opened or fetched. Unmapped images block conversion.
Mapped artwork is embedded as grayscale pixels, so the package renders
without access to the SVG, map, or PNG. The report records the source PNG's
digest; these objects have no recovered field bindings.

For gLabels layouts with a named source font, pass `--font-map fonts.json`,
for example `{"Legacy Label Sans":"monospace"}`. The report names each
substitution. Vellum uses its built-in text style; it does not load the
source font or preserve its metrics. Unmapped named fonts block conversion.

### Check and convert a `.btw` design

Start with a read-only check. It lists the original face, weight, style and
symbol slots by object, what can supply them, and any missing fields or
layout problems. `--discover` lists matching installed faces and the bundled
Carlito identities. It does not select a font.

```sh
vellum inspect label.btw --preflight --discover
vellum import-batch label.btw other.btw --preflight --json
```

`--preflight` takes no output path. Exit status 1 means at least one input
is blocked. With `--json`, read `blocked` and the ordered `results` array
even on that exit: each result includes the input filename, `resources`,
`blockers` and any unapproved `proposed` replacements. Use `--report` instead
to inspect the recovered template and migration details.

`--strict` on `import` or `import-batch` rejects unsupported features.
It does **not** certify visual fidelity. An explicitly approved substitution
can pass strict conversion as a warning and still appears as `substituted`
in preflight after reopening. Approval never overrides a separate unsupported
feature, missing requirement or layout blocker.

Map original names exactly, including table qualifiers. For example, put
`{"Product code":"sku"}` in `fields.json`. Use each resource's `requested`
key in the font map. A design using both weights may request `Label Sans`
and `Label Sans Bold` even though both identities have `family` set to
`Label Sans`. Choose the 400 and 700 faces separately. For an exact local face, copy
its identity from `exact_matches` into `fonts.json` under `linked`:

```json
{"Label Sans":{"linked":{"family":"Label Sans","weight":400,"italic":false,"sha256":"REPLACE_WITH_64_LOWERCASE_HEX_DIGITS"}}}
```

`vellum fonts` lists installed identities. To use a specific local file,
pass `--font-file face.ttf` to preflight and copy its identity from `selected`.
Repeat that option on each command that needs it unless the exact face is
installed. The link records the identity, not workstation font bytes or a
file path. A different file with the same name is not a match.

```sh
vellum import label.btw --field-map fields.json --font-map fonts.json --preflight
vellum import label.btw --field-map fields.json --font-map fonts.json -o label.vellum
vellum inspect label.vellum --preflight
vellum compile label.vellum --data row.json -f png -o proof.png
```

To **replace** a face, review the actual identity and use `substitute`
instead of `linked`. For example, for a design that requests `Calibri Bold`,
this selects Bundled Carlito Bold (`vellum fonts --carlito-license`):

```json
{"Calibri Bold":{"substitute":{"family":"Carlito","weight":700,"italic":false,"sha256":"bb5d20f79b82599ec72983597437373a80f2d2085fa91fc144fd74e876a594db"}}}
```

Save the choice as `replacement.json`. Check it without approval first,
then approve only the listed substitutions. Review spacing, glyphs and
artwork with representative data. A replacement cannot clear an independent
geometry blocker or make overflowing values fit.

```sh
vellum inspect label.btw --preflight --font-map replacement.json --field-map fields.json
vellum import label.btw --font-map replacement.json --allow-substitutes --field-map fields.json --preflight
vellum import label.btw --font-map replacement.json --allow-substitutes --field-map fields.json -o reviewed.vellum
```

Reopen `.vellum` or `.vpack` with `inspect --preflight` to check availability.
Restore the original file with `--font-file`, or relink by original face
name into a new editable copy. A changed substitution needs explicit approval.
For layouts whose placement depends on the original measurements, return to
the `.btw` to change faces. Packages retain links too; senders do not
transfer their local fonts.

```sh
vellum import saved.vpack --font-map fonts.json --font-file face.ttf -o relinked.vellum
vellum compile relinked.vellum --font-file face.ttf --data changed.json -f pdf -o changed.pdf
```

Existing explicit maps still work where supported: `{"Label Sans":"monospace"}`
for ordinary text, or `{"Label Sans":{"embedded":{"name":"Local Sans","data":"BASE64"}}}`
for a licensed, redistributable outline supplied as standard base64 bytes.
Only the latter embeds the supplied file. Repeating rows require outlines.

For symbol text, use the exact symbol face or reviewed vector artwork.
Under the exact family, `symbols` is an array of entries with the reported
`object`, original decimal `slot` (65 for U+0041), `meaning` and a `path`
of closed, filled Vellum path operations in the unit square. Set `confirmed`
to `true` only after verifying meaning, rights and replacement artwork for
that object and slot. Supply every required mark; ordinary replacement fonts
cannot stand in for symbols.

- A saved square ECC200 grid keeps its module count. A value that does not fit
  blocks output. To change the grid, edit the barcode's square side length or
  choose `auto` and check the available space and quiet zones again.
- For a table, map the table name to a local lookup-table variable. Supply
  a typed record with the declared column names and types and a unique key.
  An empty table keeps its header. Excess rows or overflowing cell data stop
  output; split large sets into separate records.
- For a mapped file-selector form, supply local named row sets. Map the
  selector as well as the visible fields. Leave the selector out of the row
  sets: choosing a set supplies its name. Each row must provide the other
  mapped text and integer fields. A change requires a fresh selection. Local
  choices and preview rows are not saved in the package. In a single manual
  record or CLI job, supply a nonblank selector tag yourself; it does not
  choose or open a file.
- For a converted serial or box-count prompt, use the local numbering
  workflow below or continue supplying one complete record per label.
- For a date-driven medical label, supply the print date explicitly. Required
  symbols need the matching face or individually confirmed artwork.

Vellum does not connect to the original database, search for data files, run scripts,
or replay form buttons or print actions. Review the reported limitations.
Dynamic energy labels with unverified text metrics or placement are
inspection-only, even with all field mappings supplied. Color artwork
requires a color-capable output; monochrome thermal output is refused.

### Number a local batch

In Studio, open **Use a list** and choose local numbering. Confirm the mapped
integer fields for the current number and total. A fresh supported import
suggests these roles; after reopening a saved design, select them explicitly.
For a simple “X of Y” label, enter one count. For boxes, also choose a text
field for parts, enter the shared fields and count for each source row, and
enter one parts value per box. Review the generated rows before exporting
the batch PDF. The job inputs stay out of the saved design.

The CLI reads the same mapped field names from an explicit JSON plan:

```sh
vellum serial-batch label.vpack --plan job.json -o labels.pdf
```

For a count-only design with integer fields `number` and `total`, use
`{"roles":{"ordinal":"number","total":"total"},"rows":[{"count":3}]}`.
For a design that also has text fields `contents` and `order`, use:

```json
{
  "roles": {"ordinal":"number","total":"total","parts":"contents"},
  "rows": [
    {"record":{"order":{"type":"text","value":"A"}},"count":2,"parts":["12","6"]},
    {"record":{"order":{"type":"text","value":"B"}},"count":1,"parts":["4"]}
  ]
}
```

This produces A 1 of 2, A 2 of 2, then B 1 of 1. Each row restarts at 1.
Supply the other mapped fields as typed values; omit generated fields from
`record`. Counts must be positive whole numbers, with at most 4,096 labels
in all. Keep the plan and expanded records within 4 MiB each. Invalid plans
produce no PDF. Review any import notice about fitting four-digit numbers
to the stock. If text crosses the stock edge, shorten the input or adjust
the layout before generating the list. This operation does not reserve or advance a production
counter, replay print actions, or remember a previous job's numbers.

Use `--stock-map stock.json` to change single-label stock without moving or
scaling objects. The map's `from` value must match the normalized `stock`
from `inspect`; its `to` value uses the same schema and millimetres. A
replacement that puts any object bounds outside the stock is refused
before output. The new
stock and built-in text can reopen in a normal Vellum package; keep the
source and conversion report for font and stock provenance.

In either Studio's import drawer, select an optional local import-mapping
JSON with `fields`, `fonts`, `stock`, or `assets`. The first three use the
same data as `--field-map`, `--font-map`, and `--stock-map`. The `assets`
object maps exact SVG references to standard base64 PNG bytes, without a
`data:` prefix. For a single image, enter the exact SVG reference shown in the
diagnostic and select a local replacement PNG directly. A drawing or mapping
value cannot open a path or fetch a URL.
Import errors are shown in the drawer and leave the existing draft intact.

For an external merge with supported text and barcode fields, pass
`--field-map fields.json`, for example `{"carton":"carton_id"}`. Map every
referenced merge field (use an identity mapping to keep its name), then pass
typed record values to `compile` or `print`. The importer does not open the
source data connection. Unresolved required merge fields, unsupported symbol
settings, and continuing counters without live-state mapping block conversion
even without `--strict`; a saved counter start value cannot replace live
state.

An operator with verified evidence of a live counter can prepare the service
handoff without converting the label:

```sh
vellum counter-handoff live-observation.txt --source-name LOT-SEQ --verified-next 0043
```

The command emits the `source_name`, `source_sha256`, and `verified_next`
fields for the service's `handoff` object. It hashes the evidence bytes as
provided and preserves `0043` as text. Keep the evidence file so its digest
can be checked. This command does not establish authorization, provision a
counter, or clear an unresolved-counter import refusal.

Batch migration takes distinct source paths and an existing output directory:

```sh
mkdir converted
vellum import-batch --strict -o converted label.vpack capture.zpl > conversion.json
```

Each successful input produces `<input filename>.vellum`; the JSON report
records the output digest, recovered objects, losses, and any per-input
failure. A batch continues after an individual failure and exits nonzero if
any file failed. Paths that cannot be represented as UTF-8 in the report
are refused per input before writing. The migration report's `blocked` flag
reflects the selected strict policy. The batch never changes the source
files or replaces earlier output.

Example templates also include a [pick-face bin label](examples/bin-location.vellum)
and a [pallet SKU/lot label](examples/pallet-lot.vellum). The carton uses typed data
from [carton-data.json](examples/carton-data.json); the bin and pallet have defaults.
`.vellum` JSON stores lengths in decimal millimetres. Data records carry explicit
types, for example `{"units":{"type":"integer","value":24}}`; identifier strings
preserve leading zeros.

## Importing existing labels

- **ZPL II, EPL2, TSPL/TSPL2, CPCL:** Editable text, supported barcodes and
  geometry, plus inline printer graphics. Supply the source printer's DPI if it
  differs from the default 203. Diagnostics identify dropped commands and device
  settings. One print format per file is imported.
- **SVG and PDF:** Reconstruct supported text, shapes, paths and inline images
  from a single label/page. `--pdf-page` selects the PDF page. Imported PDF vector
  and text are editable; it is a reconstruction rather than a PDF interpreter.
- **DYMO `.dymo`/`.label`, Brother `.lbx`, gLabels `.glabels`, NiceLabel `.nlbl`:**
  Import the supported layout objects from XML, gzip/XML, or ZIP/XML as
  applicable. Fonts, vendor-specific effects, sheet layouts, external data
  connections and scripts are reported as approximations or unsupported features.
  `--nicelabel-fallback label.prn` accepts a Zebra Print-to-File capture when the
  NiceLabel archive is unsupported or needs vendor-side rendering.
- **`.btw`:** Import supported unprotected, single-template layouts directly.
  Use the field and font maps above. Unsupported archive versions, actions
  and unresolved required data can block conversion.

See [ARCHITECTURE.md](ARCHITECTURE.md) for format boundaries, revision packages
and transport behavior. Vellum is licensed **GPL-3.0-only**; see [LICENSE](LICENSE).

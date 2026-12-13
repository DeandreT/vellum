# F03: portable international text

Vellum can shape literal or record-bound text with explicitly embedded
single-face outline TTF/OTF fonts. `vellum typography` opts one existing text
element into document schema 2 and retains its content, alignment and region.
Other elements retain their existing rendering. Older Vellum readers reject
the new document; schema-1 labels and packages still use their original fonts
and layout.

Use `--font` to retain and select a font file, or `--font-sha256` to select by
exact identity. Repeat `--fallback-font` in preference order. Missing requested
fonts and every fallback used are reported with their SHA-256, and missing
glyph coverage without a usable fallback blocks export. Studio can change the
face and fallback order on a shaped element using retained filenames or
digests, and can change its direction, alignment, size and overflow policy.
Choose the weight you want in the font file itself. Use only font files you
have permission to embed and redistribute with the label.

`--direction auto` uses the first strong character in each line. `ltr` and
`rtl` set the base direction; alignment is a separate physical placement.
There is no implicit wrapping or clipping: `--overflow error` refuses a
non-fitting region, and `--overflow shrink` fits the entire element at a
single reduced size and reports the reduction. The shared layout paints glyph
outlines in SVG/HTML, PDF and PNG; thermal exports use a raster graphic.
Exported shaped text is artwork (PDF text extraction and device-font editing
do not apply). The source stays editable. The fixture exercises Latin,
one Han character, and Arabic with Latin and numbers; it does not establish
coverage for other characters, languages or typography features.

## Reproduce the three 35 × 8 mm regions

From this directory, with `vellum` on `PATH`:

```sh
vellum typography typography-seed.vellum --element latin \
  --font fonts/VellumF03Latin.ttf --overflow error -o 01-latin.vellum
vellum typography 01-latin.vellum --element han \
  --font fonts/VellumF03Latin.ttf --fallback-font fonts/VellumF03Han.otf \
  --overflow error -o 02-han.vellum
vellum typography 02-han.vellum --element rtl \
  --font-sha256 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa \
  --fallback-font fonts/VellumF03Latin.ttf --fallback-font fonts/VellumF03Arabic.ttf \
  --overflow shrink -o f03.vellum
vellum package f03.vellum -o f03.vpack
vellum compile f03.vpack --format pdf -o f03.pdf
vellum print f03.vpack --format zpl --dpi 300 --dry-run
```

The default record has `A12 — Café`, `箱 0042`, and `رقم 0042 — A12`. The Arabic
element deliberately requests an unavailable face and an overflowing size.
Open the `.vellum` or `.vpack` in Studio to see the substitutions. Move just
the label or package to another directory, leaving the source fonts behind;
the preview and export use the original embedded bytes. The two reference
bars at x = 4 and 47 mm are independent of the text region.

## Edit a mixed-style line from blank stock

Create a blank 54 × 43 mm label. Add **Text**, set the value to `رقم 0042 — Café`
and the type size to 3 mm. Set x = 8, y = 5, width = 35 and height = 8 mm.
Choose **Embed font** on that layer for each of `VellumF03Latin.ttf`,
`VellumF03Arabic.ttf` and `VellumF03LatinBold.ttf`, in that order. The first
font converts the selected literal to one rich text object. Additional faces
join its fallback list. Undoing conversion restores the earlier document.

Enter `0042` in **Underline a phrase**. The phrase must occur once within a
run and start and end on whole-word boundaries. In the resulting run, set
**Run font** to `VellumF03LatinBold.ttf` and change **Run text** to `0107`.
Clear the font field to inherit the line's ordered fonts or set **Underline**
to `no` to remove just the underline. A chosen run face must cover its text.
The full line shares direction, alignment, one size and one overflow policy.
Choose `shrink` to fit the whole line or `error` to block overflow.

Save `.vellum` or `.vpack`, move it, and reopen without the original files.
The same layer remains editable; its span fonts travel with it. Rich text
requires template schema 4, not a new package version. Older readers reject
it. Vector and raster exports contain the rendered outlines, not editable
runs. Thermal output requires graphics; native-only profiles refuse it.
Thermal graphics align each underline to printer dots after shrink and rotation.
If the stroke is below half a dot, cannot fit the box, is obscured or uses
reverse printing, export refuses it. Increase the size or DPI for small text.

## Cycle translations without changing the label layout

Open the F03 typography package in Studio. Add a Lookup table variable
`translations` and Text variables `language` and `item_id`. Before loading
preview data, set the draft defaults to `en` and `000042` respectively. On the
`rtl` layer set the size to 3.5 mm, keep direction `auto`, set overflow to
`error`, and order the fallbacks Latin, Han, Arabic. Edit **Binding expression**
to look up only the heading; the identifier still comes from `item_id`:

```json
{"kind":"concat","value":[{"kind":"lookup","value":{"table":"translations","key":{"kind":"field","value":"language"},"column":"heading","column_type":"text"}},{"kind":"literal","value":" "},{"kind":"field","value":"item_id"},{"kind":"literal","value":" — A12"}]}
```

For the printable check, add a Code 128 bound to `item_id` in the lower strip:
x = 8, y = 38.5, width = 35, height = 4 mm, with a 0.254 mm module at 300 DPI.
Load [translations.json](translations.json) as preview data and change
`language` to `zh`, then `ar`. The translated heading changes, while the
barcode, identifier, other text regions, and reference marks stay fixed.
`de` has no row and blocks export; `long` reports overflow and exports only
if the author changes the policy to `shrink`.

Save the label or revision, move it to a different directory, reopen it, and
load the same external table. Preview language edits do not change the saved
`en` default. Switch to `ar` and back to `en` to reproduce the original
exports. For CLI compilation, pass the same typed record with `--data`; include
`"language": {"type": "text", "value": "ar"}` at the top level to select Arabic.
The catalog stays external, and the fonts travel with the revision.

## Test font provenance

The renamed fixture subsets are licensed under [SIL OFL 1.1](fonts/OFL-1.1.txt).
They contain only the glyphs needed by the fixture and its regressions, and
are test data; no font file is installed on the host or bundled with the app.
Include this attribution and the OFL text if you redistribute a generated
label or package containing the font files.

| Subset | Upstream attribution | Subset SHA-256 |
| --- | --- | --- |
| `VellumF03Latin.ttf` | Noto Sans 2.015; Copyright 2022 The Noto Project Authors ([Latin, Greek, Cyrillic](https://github.com/notofonts/latin-greek-cyrillic)) | `325bc2720f15d0938c8b5a8dfaa3a9736ef7037b178c1bf24e66b42ed051c716` |
| `VellumF03LatinBold.ttf` | Noto Sans Bold 2.015; Copyright 2022 The Noto Project Authors ([Latin, Greek, Cyrillic](https://github.com/notofonts/latin-greek-cyrillic)) | `981bc6ef764784acd3fd9d94d8734d82135a6b965b2aef2735038e6dc1538b8e` |
| `VellumF03Arabic.ttf` | Noto Sans Arabic 2.013; Copyright 2022 The Noto Project Authors ([Arabic](https://github.com/notofonts/arabic)) | `5fdd2601f05a2011a52d1c2ab8573d4abf8ca7dcfb2f831afe9156f120a2687a` |
| `VellumF03Han.otf` | Noto Sans CJK SC 2.004; © 2014–2021 Adobe ([Noto CJK](https://github.com/notofonts/noto-cjk/tree/Sans2.004)) | `8cab1c60208c76f3ee91916b9ea7eae3b69f85a299abd88881a9b68b8c3864e5` |

`subset-fonts.py --bold NotoSans-Bold.ttf` regenerates the emphasis face
from Arch's `noto-fonts` 1:2026.11.01-1 (source SHA-256
`1df075a380fc7cb898acf64c1f7b3b4dd780de3caa860178bf929de35817a913`).
`subset-fonts.py` records and checks the source-file digests. Its three original inputs
are `NotoSans-Regular.ttf` and `NotoSansArabic-Regular.ttf` from Arch's
`noto-fonts` 1:2026.11.01-1, and `NotoSansCJK-Regular.ttc` from `noto-fonts-cjk`
20240730-1. It extracts face index 2 from the collection, keeps relevant
OpenType layout tables and copyright/license records, removes hints, and
gives the subsets distinct family and PostScript names. Use fontTools 4.69.1
to reproduce the retained bytes.

## Repeating order lines

Open [order-lines.vellum](order-lines.vellum) in Studio and load the separate
[typed preview record](order-lines.json). Both CLI and Studio render `000042`
followed by `000107`. The `print_on_label` boolean hides source row 3, `000213`;
Studio reports the hidden row. Reference bars are fixed outside the detail
region, at x = 4 and 68 mm.

Select **Order lines** to edit the source table, row height, boolean condition,
or column definitions. For a new table, select an existing OpenType text
layer and enter a declared lookup-table variable in **Repeat from table**.
This opts the label into schema 3 and uses the selected layer as the first
column. Columns use the existing typed binding syntax. For example, to bind
the row identifier without dropping its leading zeros:

```json
{"kind":"row_field","value":{"column":"order_id","column_type":"text"}}
```

**Show row when** accepts a typed boolean expression. Clear it to show all
rows. Visible rows occupy consecutive slots at the configured pitch in
source order. A table with too many visible rows blocks export; cell text
uses its individual shrink or error policy. The table renders through the
same outline path as the typography fixture.

Preview records stay external. Save and reopen the `.vellum` or `.vpack`,
then load the same record again to reproduce the output. The editable design
keeps its intentional heading default, `ORDER DETAIL`, even after a
preview-only heading edit. To export the approved record from the CLI:

```sh
vellum compile order-lines.vellum --data order-lines.json --format pdf -o order-lines.pdf
```

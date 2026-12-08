# Vellum

Vellum is a standalone warehouse label template and rendering studio.
The Milestone 1 CLI and shared Rust core run without vendor runtimes,
or online rendering. Milestone 2 will add a **GPUI** native desktop shell and a
**Leptos** web shell with searchable DOM/SVG, both over the headless `editor` crate.

## Quick start

With Rust 1.90 or later, build or install the `vellum` executable from `crates/cli`:

```sh
cargo install --path crates/cli --locked
vellum inspect examples/carton-4x6.vellum
vellum compile examples/carton-4x6.vellum --data examples/carton-data.json \
  --format zpl --dpi 203 --output carton.zpl
vellum package examples/carton-4x6.vellum --output carton.vpack
vellum print carton.vpack --data examples/carton-data.json --dry-run
```

`compile` also supports `epl`, `tspl`, `cpcl`, `svg`, `html`, `pdf`, and `png`.
`print --tcp HOST[:PORT]` submits a compiled thermal payload (port 9100 by
default); the receipt confirms stream delivery. `print --dry-run
--edge-document-id ID` emits the custody receipt and EdgeAgent print command.
`inspect` and `import` accept both thermal source and vendor layout files;
`import --strict` refuses any import with unsupported-feature diagnostics.
Output files are written atomically without overwriting existing files.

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
- **BarTender:** Select a Zebra ZPL driver and use Print to File (`.prn` or `.zpl`).
  For example, `vellum import carton.prn --token-map tokens.json -o carton.vellum`
  converts captured text and barcode fields using exact tokens such as
  `{"{{CARTON_ID}}":"carton_id","%ORDER%":"order"}`. Direct `.btw` import is refused.

See [ARCHITECTURE.md](ARCHITECTURE.md) for format boundaries,
revision integrity, and print delivery. Vellum is licensed **GPL-3.0-only**; see [LICENSE](LICENSE).

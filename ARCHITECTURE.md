# Architecture

`ir` defines stock, geometry, text, binding trees, barcode styles and embedded
graphics. Its types are independent of printer or storage APIs. `expr` evaluates
typed records and validates GS1 application identifiers; `barcode` consumes
validated values and returns pure module geometry. `formats` resolves bindings
once, then serializes formats from physical coordinates and barcode geometry.
`editor` owns selection, transactional edit history, snap guidance, search,
diagnostics and previews. Its toolkit-independent studio model is shared by
GPUI `desktop` and Leptos `web`. The five shared library crates support native
Rust and `wasm32-unknown-unknown`. Native `spooler` supports raw TCP, files and OS
USB streams with a CUPS/IPP adapter interface. No shared crate performs network
or device I/O.

`web` mounts renderer-produced SVG in the DOM, keeping labels searchable and
selectable. Pointer overlays sit separately from the SVG text. Browser URL
state carries only bundled template and display choices; imports and data stay
local. `desktop` presents the DPI-aware shared raster preview with a GPUI GPU
surface and native geometry overlays. Native file and spool operations run on
GPUI's background executor. Both shells use the same printable output and
revision bytes. A draft preview may omit individual invalid layers and report
why; export and print still require a valid full render.

Positions are measured from the label's upper left. `Length` rounds physical
distances to nanometres and serializes decimal millimetres. Construction and
conversion support millimetres, inches and dots at explicit DPI. Page orientation
sets the resolved stock dimensions; element rotations are clockwise around each
element's anchor. Margins are printable-area guides. Element order is paint order.
SVG uses a millimetre viewBox and searchable text. HTML wraps that SVG with an
exact `@page`. PDF uses a physical page box, real WinAnsi text and vector paths.
PNG quantizes barcode modules to whole target dots and stays grayscale unless
visible artwork uses `rgb_raster`. Each such element stores opaque, top-down
RGB8 triples as standard base64 (up to 8192 per axis, sharing the 16 million
pixel raster budget).
Older readers reject the unfamiliar content tag. PNG, inline SVG/HTML images
and PDF DeviceRGB preserve source color, without printer calibration. Thermal
output and provisioning reject designs containing RGB artwork.

## Import and export boundaries

Importers implement public file/command structure and observable interchange
semantics. Tests use original warehouse data and independently authored
fixtures. They do not embed proprietary applications, proprietary sample
documents, vendor code, licensed fonts or recovered binary implementations.
XML imports read data only; they do not execute scripts, look up external
entities or fetch graphics. ZIP entries are read in memory without extraction.

- Zebra ASCII commands include origins/baselines, field numbers, field-hex
  decoding, standard 1D/matrix symbols, graphics boxes and `^GFA` hex/run-length/
  Z64 graphics. Unsupported stored objects, binary graphics, printer languages,
  counters or modes carry diagnostics. Native output uses safe printer forms;
  styling, compositing and unsupported geometry can trigger monochrome graphic
  output. EPL2 `GW`, TSPL `BITMAP`, and CPCL `EG` carry this fallback.
- SVG resolves basic paint, text, shapes, transformations and inline PNGs.
  Stylesheets, filters, external images and non-orthogonal text/image placement
  are outside its import subset. PDF recognizes page boxes, content paths,
  graphics state, text and basic gray/RGB images; it reports unsupported
  operators, fonts, compression and external objects. It rejects encrypted PDFs.
- DYMO imports the two saved XML layout families (Connect inches, legacy twips
  or declared units). Brother reads `label.xml`/`prop.xml`, paper and object maps.
  gLabels imports one stock definition and object layout, including compressed
  XML. NiceLabel imports supported layout XML members and standard saved items;
  unknown archive/schema variants and vendor scripts can be handled by
  Print-to-File.
- Native `.btw` import checks the container and bounded compressed stream,
  skips previews and dispatches the verified object data by archive version.
  Supported layouts become editable objects with explicit local mappings.
  A stored table schema defines types, not rows. A mapped operator selector
  uses session-local typed row sets bound to a template and source revision;
  replacing a mapping or switching choices invalidates the active preview.
  The document cannot initiate connections, run code or issue print jobs.
  Unresolved dynamic layouts are inspection-only.
- GS1-128 validates `(00)`, `(01)`, `(02)`, lot, date, count, serial, common
  logistics AIs and supported measure AIs. Check digits, field lengths,
  characters, calendar dates and non-predefined-length separators are checked.
  This is an application-identifier subset, with errors for unrecognized AIs.
- GS1 DataMatrix (`gs1_data_matrix`) is a distinct ECC200 trade-item symbol.
  Its profile requires GTIN `(01)` and supports lot `(10)`, production date
  `(11)`, packaging date `(13)`, best-before `(15)`, expiry `(17)` and serial
  `(21)`. The encoder preserves the supplied AI order and text, emits leading
  FNC1 and inserts ASCII GS after non-predefined fields when another field
  follows. The shared renderer reserves a one-module quiet zone and sends
  exact modules as a monochrome graphic for thermal formats. Plain `data_matrix`
  retains its existing meaning; older readers may reject the new variant.
  The [trade-item fixture](examples/gs1-datamatrix.vellum) has an independent
  PNG and ZPL-graphic decode check: with ZXingReader 3.2 on `PATH`, run
  `cargo test --locked -p cli --test gs1_datamatrix -- --include-ignored`.

- GS1 Digital Link QR (`gs1_digital_link_qr`) accepts a bounded
  [uncompressed Digital Link URI](https://ref.gs1.org/standards/digital-link/uri-syntax/1.7.0):
  ASCII HTTPS and `/01/<GTIN>` with the check digit, optional path qualifiers
  `(22)`, `(10)`, `(21)` in that order, and date query attributes `(11)`, `(13)`,
  `(15)`, `(17)`. This profile requires the URL parser's canonical spelling,
  including a lowercase DNS hostname, with no path prefix or trailing slash.
  Qualifier values must use Vellum's supported GS1 character set, which excludes
  parentheses even when percent-escaped. The QR symbol retains the exact URI
  bytes, including percent escapes and leading zeros. An optional caption shows
  the decoded AIs.
  The shared renderer reserves four QR modules of quiet zone and uses a
  monochrome graphic for thermal output. The studio never contacts the URI.
  With ZXingReader 3.2 on `PATH`, the [fixture](examples/gs1-digital-link.vellum)
  can be decoded with `cargo test --locked -p cli --test gs1_digital_link -- --include-ignored`.
- Standard PDF417 (`pdf417`) accepts up to 384 UTF-8 bytes without control
  characters. It uses UTF-8 ECI 26, four data columns, 3-module-tall rows,
  error correction level 2, and a 2-module quiet zone on each side. Those
  dimensions round with the selected `module` width at the requested DPI.
  The [UTF-8 fixture](examples/pdf417-utf8.vellum) can be independently decoded
  with `cargo test --locked -p cli --test pdf417 -- --include-ignored`
  with ZXingReader 3.2 on `PATH`.
- GS1 DataBar Omnidirectional and Limited take one `(01)` GTIN with its check
  digit. Limited accepts only indicator 0 or 1. DataBar Expanded starts with
  `(01)` and can encode additional supported AIs up to its capacity, preserving
  AI order, group separators and leading zeros. The shared renderer enforces
  33X, 10X and 34X minimum bar heights respectively, with X the rendered module
  width, and reserves a 1X white margin on either side. Thermal formats print
  the validated geometry as a graphic.
- `gs1_data_bar_omni_composite_a` requires exactly `(01)` GTIN followed by
  `(17)` expiration date. The date goes in the four-column CC-A component,
  above the one-module separator and linked 33X Omnidirectional component.
  Three two-module CC-A rows carry eight data codewords and four parity
  codewords. The shared renderer uses the exact stacked geometry, a one-module
  white margin on every side, and both fields in the optional caption.
- `usps_intelligent_mail` takes a 20-digit tracking string and an optional
  hyphen followed by 0, 5, 9 or 11 routing digits. Bind both fields as text
  to preserve leading zeros; the barcode identifier's second digit is 0–4.
  The encoder derives the 11-bit frame check sequence from the data. The
  renderer uses 65 four-state bars at 22 bars/inch, 3.683 mm full height and
  1.27 mm tracker height with the selected bar width. It keeps physical white
  space around the symbol and rounds each bar's position individually for
  raster/thermal output. This validates symbol data and geometry; it does not
  validate USPS assignments, mailpiece placement or mailing eligibility.

## Revision and print contracts

A `.vpack` contains the exact canonical `.vellum` JSON bytes and a versioned
manifest. `TemplatePackageManifest.template_sha256` is the lowercase digest of
those bytes. Verification checks canonical form, byte count, schema version and
digest. Runtime data is bound separately when compiling.

The CLI dry run and raw TCP send report the exact payload's byte count and
SHA-256. The dry run does not contact a printer. A raw TCP send confirms stream
delivery, without verifying a physical print or retrying an ambiguous write.

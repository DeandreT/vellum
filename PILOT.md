# Vellum 0.2.0 carton-label compatibility pilot

The qualified workflow is one 4 × 6 in warehouse carton label, rendered from
typed data to ZPL at 203 dpi. The two studios can open and edit the built-in
Shipping carton draft, preview it, and save the exact output or a revision
package. The CLI can also bind a separate data record, inspect and compile a
revision, and send the ZPL to an explicitly configured raw TCP address.

## Reference label and compatibility

- [Carton template](examples/carton-4x6.vellum) and [data record](examples/carton-data.json):
  101.6 × 152.4 mm, 812 × 1218 dots at 203 dpi. GS1-128 encodes AI `00` and
  SSCC `000123456789012343`; its human-readable text is
  `(00)000123456789012343`. The identifier is a string. Preserve its leading
  zeros and check digit. Invalid or missing required data blocks print and
  rendered export.
- `.vellum` template schema 1 and `.vpack` package format 1 are the pilot file
  formats. For an unchanged template, packaging produces the same bytes, and
  the manifest identifies the exact canonical template bytes by length and
  SHA-256. Editing draft defaults changes that revision; preview-only data
  can change the rendered bytes without changing the revision. The built-in
  studio draft uses the sample record as template defaults. Its revision
  differs from packaging the bare example in the CLI, but both produce the
  same ZPL when given the same data and DPI.
- A dry run returns the compiled payload's SHA-256 and byte count without
  opening a printer connection. Raw TCP (default port 9100) sends those bytes
  to the named destination. `sent_to_stream` is a software delivery receipt;
  it does not confirm paper output, a physical scanner read, or printer-side
  acceptance. Vellum does not automatically retry an ambiguous write.
  ZPL for this fixture uses printer-resident fonts and does not encode the
  2.5 mm media gap; gap configuration and font metrics are device-dependent.

## Pilot surfaces

- **CLI:** Source-built `vellum` on Linux. The supported carton sequence is
  `inspect`, `compile`, `package`, and `print --dry-run` or `print --tcp`.
- **Linux desktop:** Source-built GPUI `vellum-desktop`. Open the Shipping
  carton sample, inspect or edit layers and bindings, export a `.vellum`,
  `.vpack` or ZPL file, or send the selected ZPL to a configured TCP address.
  The native shell requires a working Vulkan and Linux display stack.
- **Web:** Static Leptos/WASM studio served over HTTP or HTTPS. Open the same
  sample, edit and preview it, and download artifacts. Label files and edits
  stay in the tab; download a draft before closing it. Raw TCP printing is a
  CLI and desktop feature.

Other render formats, bin and pallet samples, and the [import subsets](README.md#importing-existing-labels)
remain available. The pilot does not qualify interoperability with all printer
models, media profiles, symbologies, import file variants or production queues.
It does not qualify USB or CUPS/IPP as end-user print paths, unattended retries,
non-Linux desktop builds, or a production browser and distribution matrix.

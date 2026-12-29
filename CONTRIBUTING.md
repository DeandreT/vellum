# Contributing to Vellum

Tell us what you were trying to put on a label, what you expected and what
you saw. A small synthetic design with sample values helps others reproduce
the problem. Search existing issues first. Use `Fixes #N` when your PR
resolves the issue or `Part of #N` for one piece. Keep unrelated work separate.

## Try the change

Use Rust **1.97.1** with rustfmt and Clippy, as in [CI](.github/workflows/ci.yml).
In a shell with rustup, set `RUSTUP_TOOLCHAIN=1.97.1` in the environment.
See [Studio setup](README.md#studio) for native dependencies and web tooling.

- From the repository root, `cargo run -p desktop --bin vellum-desktop`
  opens the native studio. Try editing a bundled label, saving and reopening it.
- For web Studio, run `trunk build` in `crates/web`, then
  `python3 -m http.server --bind 127.0.0.1 --directory dist 8080` there.
  Check what survives a template switch and what needs an exported file.
- With the [CLI](README.md#cli) on your path, run
  `vellum inspect examples/carton-4x6.vellum` from the root. The
  [offline review examples](README.md#inspect-preview-and-verify-a-draft)
  also exercise bindings and expected failures without a printer.

## Check what changed

The root workspace covers `crates/*`. Its Rust checks are:

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

The [integration client](integrations/Cargo.toml) and [service](service/Cargo.toml)
have separate manifests. For API changes, compare the [OpenAPI contract](service/openapi.json)
with the actual request and response. See [Service CI](.github/workflows/service-ci.yml)
for the relevant checks. Keep CI on GitHub-hosted runners.

## Open a pull request

Explain the change and why it helps in a few sentences. Mention what stays
out of scope. Trace the [affected paths](ARCHITECTURE.md): for example,
does an older `.vellum` design still open, and do preview and export agree
at the selected stock size and DPI?

For each path you claim works, say where you ran it, what you did and what
you observed on the current change. Link longer evidence. Flag known problems
and untested cases. A preview or queue receipt alone cannot establish physical
output. Keep [qualification claims](QUALIFICATION.md) specific to the tested
version, profile and evidence.

Attach current before-and-after screenshots of visible changes directly to
the PR. Capture desktop changes in the running native app. Record interactions
such as dragging a layer. Use synthetic data and omit private labels, customer
records and credentials. For performance claims, compare the same design,
record set and output settings on the same machine before and after.

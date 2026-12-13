#!/usr/bin/env python3
"""Check user label and asset compatibility between two installed Linux slots."""

import argparse
import base64
import hashlib
import json
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import zlib


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def run(argv, *, reject=False):
    result = subprocess.run(argv, capture_output=True, text=True, timeout=30, check=False)
    require(result.returncode == (1 if reject else 0),
            f"{list(map(str, argv))}: exit {result.returncode}\n{result.stderr}")
    return result


def label_artwork(inline):
    # Distinct dark and light pixels make a missing or replaced image visible
    # in both the stored label and the compiled output.
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    png = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 2, 2, 8, 0, 0, 0, 0))
           + chunk(b"IDAT", zlib.compress(b"\x00\x00\xff\x00\x74\x15")) + chunk(b"IEND", b""))
    encoded = base64.b64encode(png).decode("ascii")
    reference = f"data:image/png;base64,{encoded}" if inline else "art/logo.png"
    svg = f"""<svg xmlns="http://www.w3.org/2000/svg" width="40mm" height="20mm" viewBox="0 0 40 20">
  <image id="logo" x="2" y="2" width="8" height="8" href="{reference}"/>
  <rect id="marker" x="15" y="4" width="7" height="5" fill="#000"/>
</svg>
"""
    return png, svg


def assets(template):
    return [element["content"] for element in template["elements"] if element["content"]["kind"] == "raster"]


def packaged(path, label, schema):
    document = json.loads(path.read_bytes())
    template = document["template"].encode("utf-8")
    require(template == label, f"{path.name} changed the editable template bytes")
    require(document["manifest"] == {
        "package_version": 1, "template_schema_version": schema,
        "template_bytes": len(template), "template_sha256": sha(template),
    }, f"{path.name} has an inconsistent revision manifest")


def exercise(args, user):
    prefix = args.prefix
    active = prefix / "current/native/vellum"
    legacy_slot = prefix / "versions" / args.baseline_slot / "native/vellum"
    newer_slot = prefix / "versions" / args.candidate_slot / "native/vellum"
    require(legacy_slot.is_file(), "missing baseline CLI")

    def activate(slot, expected_cli, version):
        run([args.activate, prefix, slot])
        require(active.resolve() == expected_cli.resolve(), f"activation did not select {slot}")
        require(run([active, "--version"]).stdout.strip() == f"vellum {version}",
                f"unexpected CLI version in {slot}")

    def cli(*commands, reject=False):
        return run([active, *commands], reject=reject)

    def file(name):
        return user / name

    def inspect(path):
        return json.loads(cli("inspect", path).stdout)["template"]

    def export(source, output):
        cli("compile", source, "--format", "png", "--dpi", "203", "-o", output)
        data = output.read_bytes()
        require(data.startswith(b"\x89PNG\r\n\x1a\n"), f"{output.name} is not an exported PNG")
        return data

    def snapshot(*paths):
        return {path: sha(path.read_bytes()) for path in paths}

    def unchanged(hashes):
        require(snapshot(*hashes) == hashes, "user-owned label or asset bytes changed")

    activate(args.baseline_slot, legacy_slot, args.baseline_version)
    source, design, revision = (file(name) for name in ("inline.svg", "editable.vellum", "original.vpack"))
    png, svg = label_artwork(inline=True)
    source.write_text(svg, encoding="utf-8")
    cli("import", source, "--strict", "-o", design)
    original = json.loads(design.read_bytes())
    raster = assets(original)
    require(original["schema_version"] == 1 and len(raster) == 1,
            "the installed baseline did not create an editable schema-1 raster label")
    cli("package", design, "-o", revision)
    packaged(revision, design.read_bytes(), 1)
    require(inspect(revision) == original, "the baseline did not reopen the original label package")
    old_png = export(revision, file("baseline.png"))

    linked = file("linked.svg")
    asset_map = file("asset-map.json")
    image = file("art/logo.png")
    image.parent.mkdir()
    image.write_bytes(png)
    linked.write_text(label_artwork(inline=False)[1], encoding="utf-8")
    asset_map.write_text(json.dumps({"art/logo.png": "art/logo.png"}), encoding="utf-8")
    # Older releases support inline image imports, but not linked-image maps.
    # Their strict import may not publish a silently flattened draft.
    denied_link = file("baseline-link.vellum")
    refusal = cli("import", linked, "--strict", "-o", denied_link, reject=True)
    require("Only inline PNG" in refusal.stderr and not denied_link.exists(),
            "baseline did not explicitly refuse unsupported linked artwork")
    font = file(args.font.name)
    shutil.copyfile(args.font, font)
    legacy_hashes = snapshot(source, design, revision, linked, asset_map, image, font)

    if args.interrupt_stage:
        # The wrapper must leave the candidate unpublished after interrupting
        # staging. Retry only after checking the still-active user workflow.
        run([args.interrupt_stage, prefix, args.candidate_slot])
        require(not newer_slot.parent.parent.exists(), "interrupted candidate was published")
        run([args.activate, prefix, args.candidate_slot], reject=True)
        require(active.resolve() == legacy_slot.resolve(), "interruption displaced baseline")
        require(inspect(design) == inspect(revision) == original, "interruption lost editable label")
        require(export(revision, file("interrupted.png")) == old_png, "interruption changed export")
        unchanged(legacy_hashes)
        run([args.retry_stage, prefix, args.candidate_slot])
        require(active.resolve() == legacy_slot.resolve(), "staging activated candidate prematurely")
        unchanged(legacy_hashes)
    require(newer_slot.is_file() and newer_slot.resolve() != legacy_slot.resolve(),
            "a distinct staged candidate is required")
    activate(args.candidate_slot, newer_slot, args.candidate_version)
    require(inspect(design) == original and inspect(revision) == original,
            "upgrade did not preserve the editable baseline label")
    repack = file("compatible-repack.vpack")
    cli("package", revision, "-o", repack)
    require(repack.read_bytes() == revision.read_bytes(), "an unchanged revision repacked differently")
    new_png = export(repack, file("upgraded-compatible.png"))
    require(new_png == old_png, "the upgraded compatible label changed its raster export")

    mapped = file("mapped.vellum")
    converted = cli("import", linked, "--strict", "--asset-map", asset_map, "-o", mapped)
    require(sha(png) in converted.stderr, "linked asset import did not report the original PNG digest")
    mapped_label = json.loads(mapped.read_bytes())
    require(len(assets(mapped_label)) == 1 and assets(mapped_label) == raster,
            "mapped artwork was not embedded as the expected raster")
    mapped_pack = file("mapped.vpack")
    cli("package", mapped, "-o", mapped_pack)
    packaged(mapped_pack, mapped.read_bytes(), 1)

    text_seed = file("font-seed.vellum")
    # Derive a user draft from the old client artifact, retaining the raster.
    font_label = {**original, "elements": [*original["elements"], {
        "id": "caption", "name": "User caption",
        "bounds": {"x": 15, "y": 6, "width": 20, "height": 10},
        "content": {"kind": "text", "text": "Café 0042", "style": {"size": 3}},
    }]}
    text_seed.write_text(json.dumps(font_label), encoding="utf-8")
    require(inspect(text_seed)["schema_version"] == 1, "invalid editable schema-1 font seed")
    upgraded = file("newer-only.vellum")
    cli("typography", text_seed, "--element", "caption", "--font", font, "--overflow", "error", "-o", upgraded)
    newer_original = inspect(upgraded)
    require(newer_original["schema_version"] == 2 and assets(newer_original) == raster,
            "typography did not retain the editable raster label under schema 2")
    font_digest = sha(font.read_bytes())
    require(font_digest in newer_original["fonts"], "the selected font was not embedded")
    upgraded_pack = file("newer-only.vpack")
    cli("package", upgraded, "-o", upgraded_pack)
    packaged(upgraded_pack, upgraded.read_bytes(), 2)
    baseline_upgraded_png = export(upgraded, file("newer-original.png"))

    # Move packages without their source assets; hold the original source
    # different from the linked/uploaded forms and preserve every user file.
    holding = file("source-assets-offline")
    holding.mkdir()
    moved = [(image, holding / image.name), (font, holding / font.name)]
    for original_path, parked in moved:
        original_path.rename(parked)
    parked_hashes = {parked: legacy_hashes[original_path] for original_path, parked in moved}
    portable = file("portable")
    portable.mkdir()
    relocated_mapped = portable / mapped_pack.name
    relocated_newer = portable / upgraded_pack.name
    mapped_pack.rename(relocated_mapped)
    upgraded_pack.rename(relocated_newer)
    try:
        require(inspect(relocated_mapped) == mapped_label, "relocated linked artwork package did not reopen")
        require(export(relocated_mapped, file("mapped.png")) == old_png,
                "embedded linked artwork did not render without the original PNG")
        require(inspect(relocated_newer) == newer_original, "relocated schema-2 package did not reopen")
        require(export(relocated_newer, file("relocated-newer.png")) == baseline_upgraded_png,
                "embedded font did not render without the original font file")
        unchanged(parked_hashes)
    finally:
        for original_path, parked in moved:
            parked.rename(original_path)
    unchanged(legacy_hashes)
    retained = {**legacy_hashes, **snapshot(repack, mapped, relocated_mapped, text_seed, upgraded, relocated_newer)}

    activate(args.baseline_slot, legacy_slot, args.baseline_version)
    for path in (design, revision, repack):
        require(inspect(path) == original, f"rollback could no longer open {path.name}")
    require(inspect(relocated_mapped) == mapped_label, "rollback could not open the compatible embedded artwork")
    require(export(relocated_mapped, file("rollback-mapped.png")) == old_png,
            "rollback changed embedded artwork output")
    require(export(revision, file("rollback-original.png")) == old_png,
            "rollback changed original embedded artwork output")

    rejected = {}
    for path in (upgraded, relocated_newer):
        response = cli("inspect", path, reject=True)
        require("shaped_text" in response.stderr or "schema" in response.stderr.lower(),
                f"old client did not report the unsupported upgraded {path.name} input")
        refused = file(f"refused-{path.suffix[1:]}.vellum")
        # Repack must fail on the incompatible input rather than creating a
        # flattened or partially downgraded result. Also exercise old import
        # for editable inputs, which uses a separate parser entry point.
        cli("package", path, "-o", refused, reject=True)
        require(not refused.exists(), f"failed repack created {refused.name}")
        if path == upgraded:
            cli("import", path, "-o", refused, reject=True)
            require(not refused.exists(), "failed import created a downgraded draft")
        cli("compile", path, "--format", "png", "-o", file("refused.png"), reject=True)
        require(not file("refused.png").exists(), "failed compile created an export")
        rejected[path.suffix] = response.stderr.strip()
    unchanged(retained)

    # Confirm the upgraded-only files remain useful after the old version's
    # denials, then leave the supplied install prefix rolled back to baseline.
    activate(args.candidate_slot, newer_slot, args.candidate_version)
    try:
        require(inspect(upgraded) == inspect(relocated_newer) == newer_original,
                "newer-only draft was no longer editable after rollback")
    finally:
        activate(args.baseline_slot, legacy_slot, args.baseline_version)
    unchanged(retained)
    return {
        "baseline_cli_sha256": sha(legacy_slot.read_bytes()),
        "candidate_cli_sha256": sha(newer_slot.read_bytes()),
        "baseline_version": args.baseline_version,
        "candidate_version": args.candidate_version,
        "interrupted_candidate_stage_checked": bool(args.interrupt_stage),
        "compatible_raster_export_sha256": sha(old_png),
        "newer_raster_export_sha256": sha(baseline_upgraded_png),
        "old_client_refusals": rejected,
        "retained_user_file_sha256": {str(path.relative_to(user)): digest for path, digest in retained.items()},
        "active_slot": args.baseline_slot,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--prefix", type=Path, required=True, help="disposable install prefix")
    parser.add_argument("--interrupt-stage", type=Path, help="interrupt candidate staging (PREFIX SLOT)")
    parser.add_argument("--retry-stage", type=Path, help="stage candidate cleanly (PREFIX SLOT)")
    parser.add_argument("--activate", type=Path, required=True, help="executable accepting PREFIX SLOT")
    parser.add_argument("--baseline-slot", required=True)
    parser.add_argument("--baseline-version", default="1.0.0")
    parser.add_argument("--candidate-slot", required=True)
    parser.add_argument("--candidate-version", required=True)
    parser.add_argument("--font", type=Path, required=True, help="redistributable Latin font (e.g. VellumF03Latin.ttf)")
    parser.add_argument("--scratch", type=Path, required=True, help="private, task-owned parent outside the install prefix")
    args = parser.parse_args()
    if bool(args.interrupt_stage) != bool(args.retry_stage):
        parser.error("provide both staging wrappers or neither")
    args.prefix = args.prefix.resolve(strict=True)
    args.activate = args.activate.resolve(strict=True)
    args.scratch = args.scratch.resolve(strict=True)
    if args.scratch == args.prefix or args.scratch.is_relative_to(args.prefix):
        parser.error("--scratch must be outside the install prefix")
    for slot in (args.baseline_slot, args.candidate_slot):
        if not slot or Path(slot).name != slot or slot == "..":
            parser.error("slots must be simple names within versions")
    with tempfile.TemporaryDirectory(prefix="vellum-label-user.", dir=args.scratch) as directory:
        print(json.dumps(exercise(args, Path(directory)), ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()

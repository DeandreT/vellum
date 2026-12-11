#!/usr/bin/env python3
"""Render and retain F08 software inputs for four explicit thermal languages."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tempfile


REPO = Path(__file__).resolve().parents[1]
CARTON_HASH = "c1a4c094c537d80ac46ba6624a174f3c8d501fe665a63eafcd2ea8a6411f7ed2"


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n")
    return path


def extract_graphic(language, data):
    if language == "zpl":
        return b"".join(bytes.fromhex(hexes.decode()) for hexes in
                        re.findall(rb"\^GFA,\d+,\d+,\d+,([A-F0-9]+)\^FS", data))
    if language == "cpcl":
        return b"".join(bytes.fromhex(hexes.decode()) for hexes in
                        re.findall(rb"EG \d+ \d+ 0 \d+ ([A-F0-9]+)\r\n", data))
    head = rb"GW0,0,(\d+),(\d+)," if language == "epl" else rb"BITMAP 0,0,(\d+),(\d+),0,"
    match = re.search(head, data)
    assert match, language
    length = int(match[1]) * int(match[2])
    raw = data[match.end():match.end() + length]
    assert len(raw) == length
    return bytes(byte ^ 0xff for byte in raw)


def run(vellum, font_path, subset_path, root):
    def cli(name, *args, error=None):
        result = subprocess.run([vellum, *args], capture_output=True, text=True, timeout=15)
        (root / f"{name}.json").write_text(result.stdout)
        (root / f"{name}.log").write_text(result.stderr)
        if error is None:
            assert result.returncode == 0, (args, result.stderr)
            return json.loads(result.stdout)
        assert result.returncode != 0 and error in result.stderr, (args, result)

    def profile(language, mode, **options):
        return write_json(root / f"{language}-{mode}.profile", {
            "format": language, "dpi": 203, "output": {"mode": mode, **options},
        })

    def compile_label(name, language, source, record, policy, *args, error=None):
        output = root / f"{name}.{language}"
        cli(name, "compile", source, "--data", record, "--format", language, "-o", output,
            "--thermal-profile", policy, *args, error=error)
        if error is not None:
            assert not output.exists(), output
            return None
        return output.read_bytes()

    template = {
        "schema_version": 1, "name": "F08 software print language sample",
        "stock": {"width": 25.4, "height": 25.4},
        "variables": {"dock": {"kind": "text"}},
        "elements": [{
            "id": "dock", "bounds": {"x": 2, "y": 3, "width": 20, "height": 4},
            "content": {"kind": "field", "value": {"kind": "field", "value": "dock"},
                        "style": {"size": 2}},
        }],
    }
    label = write_json(root / "dock.vellum", template)
    record = write_json(root / "dock.record", {"dock": {"type": "text", "value": "DOCK ^~_7"}})
    carton = REPO / "examples/carton-4x6.vellum"
    carton_data = REPO / "examples/carton-data.json"
    reference = compile_label("carton", "zpl", carton, carton_data, profile("zpl", "native"))
    assert len(reference) == 544 and hashlib.sha256(reference).hexdigest() == CARTON_HASH
    native_markers = {"zpl": b"^A0N", "epl": b'\r\nA', "tspl": b"\r\nTEXT ", "cpcl": b"\r\nTEXT "}
    packed = None
    for language, marker in native_markers.items():
        native = profile(language, "native")
        raster = profile(language, "raster")
        payload = compile_label(f"{language}-native", language, label, record, native)
        assert marker in payload
        payload = compile_label(f"{language}-raster", language, label, record, raster)
        assert marker not in payload
        graphic = extract_graphic(language, payload)
        assert len(graphic) == 26 * 203 and any(graphic)
        if packed is None:
            packed = graphic
        assert graphic == packed
    unicode_record = write_json(
        root / "dock-unicode.record", {"dock": {"type": "text", "value": "DOCK 🧪"}},
    )
    compile_label("native-refused", "zpl", label, unicode_record, profile("zpl", "native"),
                  error="native-only thermal profile")
    compile_label("glyph-refused", "zpl", label, unicode_record, profile("zpl", "raster"),
                  error="cannot render a required glyph")
    compile_label("language-refused", "cpcl", label, record, profile("zpl", "native"),
                  error="declared language and DPI")

    template["elements"].append({
        "id": "mark", "bounds": {"x": 2, "y": 8, "width": 1.001, "height": 0.2502},
        "content": {"kind": "raster", "width": 8, "height": 2, "grayscale": [
            0, 255, 0, 255, 255, 0, 255, 0, 255, 0, 255, 0, 0, 255, 0, 255,
        ]},
    })
    resident = write_json(root / "resident.vellum", template)
    font = font_path.read_bytes()
    font_hash = hashlib.sha256(font).hexdigest()
    recall = profile(
        "zpl", "zpl_recall", form="R:SHIPPING.ZPL", graphics={"mark": "R:MARK.GRF"},
        font={"name": "E:VELLUM.TTF", "sha256": font_hash},
    )
    downloads = root / "provision.zpl"
    args = ["thermal-provision", resident, "--thermal-profile", recall, "-o", downloads]
    cli("missing-font", *args, error="E:VELLUM.TTF: required resident asset is missing")
    invalid_font = root / "wrong.ttf"
    invalid_font.write_bytes(b"not a font")
    cli("invalid-font", *args, "--font-file", invalid_font, error="match its declared SHA-256")
    if subset_path is not None:
        subset_hash = hashlib.sha256(subset_path.read_bytes()).hexdigest()
        subset_profile = json.loads(recall.read_text())
        subset_profile["output"]["font"]["sha256"] = subset_hash
        policy = write_json(root / "subset.profile", subset_profile)
        cli("subset-font", "thermal-provision", resident, "--thermal-profile", policy,
            "--font-file", subset_path, "-o", downloads, error="font lacks printable ASCII glyph")
        assert not downloads.exists()
    inventory = cli("provision", *args, "--font-file", font_path)
    data = downloads.read_bytes()
    header = f"~DYE:VELLUM.TTF,B,T,{len(font)},,".encode()
    assert data.startswith(header + font + b"\n~DGR:MARK.GRF,2,1,A55A\n"), data[:100]
    form_at = data.index(b"^XA\n^DFR:SHIPPING.ZPL^FS\n", len(header) + len(font))
    assert b"^FN1^FS" in data[form_at:]
    assert b"DOCK" not in data[form_at:]
    assert b"^A@N,16,9,E:VELLUM.TTF^FN1" in data[form_at:]
    assert b"^XGR:MARK.GRF,1,1^FS" in data[form_at:]
    assert inventory["assets"] == {
        "E:VELLUM.TTF": font_hash,
        "R:MARK.GRF": hashlib.sha256(b"\x00\x00\x00\x01\xa5\x5a").hexdigest(),
        "R:SHIPPING.ZPL": hashlib.sha256(data[form_at:]).hexdigest(),
    }
    verified = write_json(root / "station.inventory", inventory)
    compile_label("inventory-refused", "zpl", resident, record, recall,
                  error="required resident asset is missing")
    assets = dict(inventory["assets"])
    del assets["R:MARK.GRF"]
    incomplete = write_json(root / "missing.inventory", {"assets": assets})
    compile_label("graphic-refused", "zpl", resident, record, recall, "--resident-inventory",
                  incomplete, error="R:MARK.GRF: required resident asset is missing")
    assets["R:MARK.GRF"] = "f" * 64
    stale = write_json(root / "stale.inventory", {"assets": assets})
    compile_label("version-refused", "zpl", resident, record, recall, "--resident-inventory",
                  stale, error="resident asset SHA-256 differs")
    recall_bytes = compile_label("recall", "zpl", resident, record, recall,
                                 "--resident-inventory", verified)
    assert recall_bytes == b"^XA\n^CI28\n^XFR:SHIPPING.ZPL^FS\n^FN1^FH_^FDDOCK _5E_7E_5F7^FS\n^XZ\n"

    captured = root / "capture"
    captured.mkdir()
    routes = write_json(root / "routes.json", {"fixture": {
        "format": "zpl", "destination": {"type": "capture_file", "directory": str(captured)},
    }})
    cli("managed-recall", "print", resident, "--data", record, "--thermal-profile", recall,
        "--resident-inventory", verified, "--route", "fixture", "--routes", routes,
        "--journal", root / "journal.jsonl", "--job-id", "resident-1")
    assert (captured / "resident-1.print").read_bytes() == recall_bytes


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("vellum", type=Path)
    parser.add_argument("--font", type=Path, required=True, help="an operator-approved TrueType fixture")
    parser.add_argument("--subset-font", type=Path, help="a valid TrueType font missing some printable ASCII")
    parser.add_argument("--scratch", type=Path, required=True, help="existing private fixture directory")
    args = parser.parse_args()
    root = Path(tempfile.mkdtemp(prefix="thermal-", dir=args.scratch.resolve(strict=True)))
    print(f"Thermal software receipts: {root}", flush=True)
    run(args.vellum.resolve(strict=True), args.font.resolve(strict=True), args.subset_font, root)
    print("PASS: four native/raster languages, exact F01, ZPL assets and variable recall")


if __name__ == "__main__":
    main()

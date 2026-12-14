#!/usr/bin/env python3
"""Render and retain F08 software inputs for four explicit thermal languages."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import tempfile


REPO = Path(__file__).resolve().parents[1]
CARTON_HASH = "c1a4c094c537d80ac46ba6624a174f3c8d501fe665a63eafcd2ea8a6411f7ed2"
RESIDENT = REPO / "examples/print-qualification"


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
    default = root / "carton-default.zpl"
    cli("carton-default", "compile", carton, "--data", carton_data, "--format", "zpl", "-o", default)
    assert default.read_bytes() == reference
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

    def export_capture(journal, job_id):
        result = subprocess.run(
            [vellum, "agent", "export-capture", "--journal", journal, "--job-id", job_id],
            capture_output=True, timeout=15,
        )
        assert result.returncode == 0, (job_id, result.stderr)
        return result.stdout

    if os.name == "nt":
        journal = root / "journal.jsonl"
        ledger = root / "capture.bin"
        journal.touch(exist_ok=False)
        ledger.touch(exist_ok=False)
        cli("prepare-local", "agent", "prepare-local", "--journal", journal, "--ledger", ledger)
        routes = write_json(root / "routes.json", {"fixture": {
            "format": "zpl", "destination": {"type": "capture_ledger"},
        }})
        cli("managed-recall", "print", resident, "--data", record, "--thermal-profile", recall,
            "--resident-inventory", verified, "--route", "fixture", "--routes", routes,
            "--prepared", "--journal", journal, "--job-id", "resident-1")
        assert export_capture(journal, "resident-1") == recall_bytes
    else:
        captured = root / "capture"
        captured.mkdir()
        routes = write_json(root / "routes.json", {"fixture": {
            "format": "zpl", "destination": {"type": "capture_file", "directory": str(captured)},
        }})
        cli("managed-recall", "print", resident, "--data", record, "--thermal-profile", recall,
            "--resident-inventory", verified, "--route", "fixture", "--routes", routes,
            "--journal", root / "journal.jsonl", "--job-id", "resident-1")
        assert (captured / "resident-1.print").read_bytes() == recall_bytes

    check_line_profiles(root, cli, compile_label, export_capture)


def check_line_profiles(root, cli, compile_label, export_capture):
    records = json.loads((RESIDENT / "resident-records.json").read_text())
    if os.name == "nt":
        resident_journal = root / "resident-journal.jsonl"
        resident_ledger = root / "resident-capture.bin"
        resident_journal.touch(exist_ok=False)
        resident_ledger.touch(exist_ok=False)
        cli("prepare-resident", "agent", "prepare-local",
            "--journal", resident_journal, "--ledger", resident_ledger)
        destinations = {lang: {
            "format": lang, "destination": {"type": "capture_ledger"},
        } for lang in ("tspl", "epl", "cpcl")}
        captured = None
    else:
        resident_journal = root / "resident-journal.jsonl"
        captured = root / "resident-capture"
        captured.mkdir()
        destinations = {lang: {
            "format": lang, "destination": {"type": "capture_file", "directory": str(captured)},
        } for lang in ("tspl", "epl", "cpcl")}
    routes = write_json(root / "resident-routes.json", destinations)
    reference_forms = {
        "tspl": (
            b'DOWNLOAD "DOCK1.BAS"\r\nIF LOF("DOCK1.DAT")<>8 THEN\r\nEND\r\nENDIF\r\n'
            b'OPEN "DOCK1.DAT",0\r\nSEEK 0,0\r\nV00$=FREAD$(0,6)\r\nV01$=FREAD$(0,2)\r\n'
            b'CLOSE 0\r\nSIZE 25.4 mm,25.4 mm\r\nGAP 2.5 mm,0 mm\r\nDIRECTION 0,0\r\nCLS\r\n'
            b'TEXT 16,24,"1",0,1,1,V00$\r\nTEXT 16,48,"1",0,1,1,V01$\r\n'
            b'PUTBMP 16,96,"MARK1.BMP"\r\nPRINT 1,1\r\nEOP\r\n'
        ),
        "epl": (
            b'FS"DOCK1"\r\nV00,6,N,""\r\nV01,2,N,""\r\n'
            b'A16,24,0,1,1,1,N,V00\r\nA16,48,0,1,1,1,N,V01\r\nGG16,96,"MARK1"\r\nFE\r\n'
        ),
        "cpcl": (
            b'! DF DOCK1.FMT\r\n! 0 200 200 203 1\r\nPAGE-WIDTH 203\r\n'
            b'TEXT 0 0 16 24 \\\\\r\nTEXT 0 0 16 48 \\\\\r\nFORM\r\nPRINT\r\n'
        ),
    }
    for lang, profile_name, form, graphic in (
        ("tspl", "tspl2", "DOCK1.BAS", "MARK1.BMP"),
        ("epl", "epl2", "DOCK1", "MARK1"),
        ("cpcl", "cpcl", "DOCK1.FMT", None),
    ):
        profile = RESIDENT / f"resident-{profile_name}.json"
        template = RESIDENT / ("resident-graphic.vellum" if graphic else "resident-text.vellum")
        download = root / f"provision.{lang}"
        inventory = cli(f"provision-{lang}", "thermal-provision", template,
                        "--thermal-profile", profile, "-o", download)
        data = download.read_bytes()
        form_bytes = reference_forms[lang]
        assert data.endswith(form_bytes)
        expected = {form: hashlib.sha256(form_bytes).hexdigest()}
        if graphic:
            if lang == "tspl":
                header = b'DOWNLOAD "MARK1.BMP",70,'
                image = data[len(header):len(header)+70]
                assert image[:2] == b"BM" and len(image) == 70
                assert struct.unpack_from("<III", image, 2) == (70, 0, 62)
                assert struct.unpack_from("<IIHH", image, 18) == (8, 2, 1, 1)
                assert image[54:62] == b'\xff\xff\xff\x00\x00\x00\x00\x00'
                assert image[62:] == b'\x5a\0\0\0\xa5\0\0\0'
                (root / graphic).write_bytes(image)
            else:
                header = b'GK"MARK1"\r\nGK"MARK1"\r\nGM"MARK1"134\r\n'
                image = data[len(header):len(header)+134]
                assert image[:4] == b'\x0a\x05\x01\x01'
                assert struct.unpack_from("<HH", image, 8) == (7, 1)
                assert image[65:70] == b'\x01\x02\x00\x01\x00'
                assert image[16:22] == b'\x00\x00\x00\xff\xff\xff'
                assert image[128:] == b'\x5a\xc1\xff\xa5\xc1\xff'
                (root / "MARK1.PCX").write_bytes(image)
            assert data == header + image + b"\r\n" + form_bytes
            expected[graphic] = hashlib.sha256(image).hexdigest()
        else:
            assert data == form_bytes
        assert inventory == {"assets": expected}
        verified = write_json(root / f"verified-{lang}.json", inventory)

        for index, ((dock, shift), record) in enumerate(zip(
            (("000042", "01"), ("000107", "02")), records,
        )):
            name = f"{lang}-recall-{index}"
            data_file = write_json(root / f"{name}.record", record)
            recall = compile_label(name, lang, template, data_file, profile,
                                   "--resident-inventory", verified)
            commands = {
                "tspl": f'KILL "DOCK1.DAT"\r\nDOWNLOAD "DOCK1.DAT",8,{dock}{shift}\r\nRUN "DOCK1.BAS"\r\n',
                "epl": f'\r\nN\r\nq203\r\nQ203,20\r\nFR"DOCK1"\r\n?\r\n{dock}\r\n{shift}\r\nP1\r\n',
                "cpcl": f'! UF DOCK1.FMT\r\n{dock}\r\n{shift}\r\n',
            }
            assert recall == commands[lang].encode(), recall
            extra = ("--prepared",) if os.name == "nt" else ()
            receipt = cli(f"capture-{name}", "print", template, "--format", lang,
                          "--data", data_file, "--thermal-profile", profile,
                          "--resident-inventory", verified, "--route", lang, "--routes",
                          routes, *extra, "--journal", resident_journal, "--job-id", name)
            if os.name == "nt":
                assert receipt["outcome"]["evidence"]["kind"] == "capture_ledger"
                assert export_capture(resident_journal, name) == recall
            else:
                assert receipt["outcome"]["evidence"]["kind"] == "capture_file"
                assert (captured / f"{name}.print").read_bytes() == recall

        absent = dict(expected)
        del absent[graphic or form]
        empty_inventory = write_json(root / f"missing-{lang}.json", {"assets": absent})
        record = root / f"{lang}-recall-0.record"
        compile_label(f"{lang}-missing", lang, template, record, profile, "--resident-inventory",
                      empty_inventory, error="required resident asset is missing")
        stale = write_json(root / f"stale-{lang}.json", {"assets": dict(expected, **{form: "f"*64})})
        compile_label(f"{lang}-stale", lang, template, record, profile, "--resident-inventory",
                      stale, error="resident asset SHA-256 differs")
        for case, value in (("command", '0"00X1'), ("line-break", "000\nP1"), ("short", "0042")):
            bad = write_json(root / f"{lang}-{case}.record", dict(records[0], dock={
                "type": "text", "value": value,
            }))
            compile_label(f"{lang}-{case}-refused", lang, template, bad, profile,
                          "--resident-inventory", verified, error="requires exactly 6 ASCII")

        cli(f"{lang}-unsupported-font", "thermal-provision", template, "--thermal-profile",
            profile, "--font-file", root / "wrong.ttf", "-o", root / "unsupported.out",
            error="font download is unsupported")
        assert not (root / "unsupported.out").exists()

    epl = json.loads((RESIDENT / "resident-epl2.json").read_text())
    del epl["output"]["graphics"]
    stock = json.loads((RESIDENT / "resident-text.vellum").read_text())
    for dpi, gap_mm, dots in (
        (203, 0, 0), (203, 0.01, None), (203, 1, None), (203, 1.88, None),
        (203, 2, 16), (203, 30, 240), (203, 30.15, None),
        (300, 0, 0), (300, 0.01, None), (300, 1.44, None), (300, 1.524, 18),
        (300, 20.32, 240), (300, 20.4, None), (600, 0, None),
    ):
        name = f"epl-gap-{dpi}-{gap_mm}"
        policy = write_json(root / f"{name}.profile", dict(epl, dpi=dpi))
        stock["stock"]["gap"] = gap_mm
        source = write_json(root / f"{name}.vellum", stock)
        error = None
        if dpi == 600:
            error = "EPL2 requires 203 or 300 dpi"
        elif dots is None:
            error = "EPL2 gap must be zero"
        output = root / f"{name}.download"
        cli(name, "thermal-provision", source, "--thermal-profile", policy, "-o", output,
            error=error)
        assert output.exists() == (error is None)
        recall = compile_label(f"{name}-recall", "epl", source, root / "epl-recall-0.record",
                               policy, "--dpi", str(dpi), "--resident-inventory",
                               root / f"{name}.json" if not error else root / "verified-epl.json",
                               error=error)
        if not error:
            assert f"Q{dpi},{dots}\r\n".encode() in recall

    cli("cpcl-unsupported-graphic", "thermal-provision", RESIDENT / "resident-graphic.vellum",
        "--thermal-profile", RESIDENT / "resident-cpcl.json", "-o", root / "unsupported.out",
        error="CPCL resident graphics are unsupported")
    assert not (root / "unsupported.out").exists()
    for case, changes, error in (
        ("dpi", {"dpi": 300}, "requires 203 dpi"),
        ("dialect", {"format": "epl"}, "dialect does not match"),
        ("startup", {"form": "AUTOEXEC.FMT"}, "automatic startup names are reserved"),
    ):
        policy = json.loads((RESIDENT / "resident-cpcl.json").read_text())
        target = policy["output"] if "form" in changes else policy
        target.update(changes)
        invalid = write_json(root / f"{case}.profile", policy)
        cli(f"unsupported-{case}", "thermal-provision", RESIDENT / "resident-text.vellum",
            "--thermal-profile", invalid, "-o", root / "unsupported.out", error=error)
        assert not (root / "unsupported.out").exists()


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
    print("PASS: four native/raster languages, exact F01, and resident provision/recall captures")


if __name__ == "__main__":
    main()

"""Check an already verified Vellum CLI and its shipped examples."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory


SSCC = "000123456789012343"
ZPL_SHA = "c1a4c094c537d80ac46ba6624a174f3c8d501fe665a63eafcd2ea8a6411f7ed2"
TEMPLATE_SHA = "d18527990d306396028ac2df9ade083563d2ec6e037feac114ea18d2bf9ca2c2"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def check(cli, examples, version, directory):
    def run(*args, failure=None):
        result = subprocess.run(
            [str(cli), *args], cwd=directory, capture_output=True,
            encoding="utf-8", errors="replace", timeout=90,
        )
        if failure is not None:
            require(result.returncode != 0 and failure in result.stderr.lower(),
                    f"{args[0]} did not reject the fixture: {result.stderr.strip()}")
        else:
            require(result.returncode == 0,
                    f"{args[0]} failed ({result.returncode}): {result.stderr.strip()}")
        return result.stdout.strip()

    def report(*args):
        return json.loads(run(*args))

    require(run("--version") == f"vellum {version}", "Wrong installed CLI version")
    for name in ("carton-4x6.vellum", "carton-data.json", "bin-location.vellum"):
        shutil.copyfile(examples / name, directory / name)

    carton = "carton-4x6.vellum"
    record = "carton-data.json"
    revision = "carton.vpack"
    manifest = report("package", carton, "--output", revision)
    require(manifest["template_sha256"] == TEMPLATE_SHA, "Carton revision digest changed")
    require(report("inspect", revision)["manifest"] == manifest, "Reopened carton manifest differs")
    bin_revision = report("package", "bin-location.vellum", "--output", "bin.vpack")
    require(report("inspect", "bin.vpack")["manifest"] == bin_revision, "Reopened bin manifest differs")

    compiled = ("--data", record, "--format", "zpl", "--dpi", "203")
    report("compile", carton, *compiled, "--output", "carton.zpl")
    report("compile", revision, *compiled, "--output", "revision.zpl")
    zpl = (directory / "carton.zpl").read_bytes()
    require(zpl == (directory / "revision.zpl").read_bytes(), "Package output differs from template")
    require(len(zpl) == 544 and sha256(zpl).hexdigest() == ZPL_SHA, "Reference ZPL differs")
    require(zpl.startswith(b"^XA\n^PW812^LL1218") and SSCC.encode() in zpl,
            "Reference dimensions or identifier differ")
    receipt = report("print", revision, "--data", record, "--dpi", "203", "--dry-run")
    require(receipt == {"status": "dry_run", "format": "zpl",
                        "payload": {"bytes": len(zpl), "sha256": ZPL_SHA}},
            "Dry-run receipt does not identify the exact reference payload")

    values = json.loads((directory / record).read_text(encoding="utf-8"))
    invalid = {**values, "sscc": {"type": "text", "value": "000123456789012344"}}
    (directory / "invalid.json").write_text(json.dumps(invalid), encoding="utf-8")
    run("compile", carton, "--data", "invalid.json", "--format", "zpl",
        "--output", "invalid.zpl", failure="check digit")
    require(not (directory / "invalid.zpl").exists(), "Invalid input created output")
    del values["sscc"]
    (directory / "missing.json").write_text(json.dumps(values), encoding="utf-8")
    run("compile", carton, "--data", "missing.json", "--format", "zpl",
        "--output", "missing.zpl", failure="sscc")
    require(not (directory / "missing.zpl").exists(), "Missing SSCC created output")
    existing = directory / "existing.zpl"
    sentinel = b"pre-existing output, not the reference label\n"
    existing.write_bytes(sentinel)
    # The OS error text for an existing file varies by platform and locale.
    run("compile", carton, *compiled, "--output", existing.name, failure="")
    require(existing.read_bytes() == sentinel, "Existing output was overwritten")
    return receipt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, required=True, help="extracted vellum or vellum.exe")
    parser.add_argument("--examples", type=Path, required=True, help="shipped examples directory")
    parser.add_argument("--version", required=True, help="expected version, without the v prefix")
    args = parser.parse_args()
    try:
        with TemporaryDirectory(prefix="vellum carton ") as temporary:
            receipt = check(args.cli.resolve(), args.examples.resolve(), args.version, Path(temporary))
    except (OSError, ValueError, KeyError, subprocess.TimeoutExpired) as error:
        parser.exit(1, f"Installed carton check failed: {error}\n")
    print(json.dumps({"case": "F01", "version": args.version, "receipt": receipt}))


if __name__ == "__main__":
    main()

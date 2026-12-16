"""Check a hosted Studio notice tree against the actual locked crate archives."""

import hashlib
import os
from pathlib import Path
import re
import runpy
import subprocess
import sys
import tarfile
import tempfile
import tomllib


def linked_packages():
    # Independently prune host branches of the expanded normal tree. A crate
    # used both by a macro and by Studio must still be counted on the latter path.
    tree = subprocess.check_output([
        "cargo", "tree", "--locked", "-p", "web", "--target", "wasm32-unknown-unknown",
        "--edges", "normal", "--prefix", "depth", "--no-dedupe",
    ], text=True)
    result = set()
    host = None
    for line in tree.splitlines():
        depth, name, version, suffix = re.fullmatch(r"(\d+)(\S+) v(\S+)(.*)", line).groups()
        depth = int(depth)
        if host is not None and depth > host:
            continue
        host = depth if "(proc-macro)" in suffix else None
        if not suffix:
            result.add((name, version))
    return result


def verify(output):
    packages = linked_packages()
    index = (output / "LICENSES.txt").read_bytes().decode()
    assert "<copyright holders>" not in index
    cache = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")) / "registry/cache"
    pins = {(p["name"], p["version"]): p["checksum"]
            for p in tomllib.loads(Path("Cargo.lock").read_text())["package"] if "checksum" in p}
    for name, version in sorted(packages):
        assert f"=== {name} {version} (" in index, (name, version)
        package = f"{name}-{version}"
        archive, = cache.glob(f"index.crates.io-*/{package}.crate")
        assert hashlib.sha256(archive.read_bytes()).hexdigest() == pins[name, version]
        with tarfile.open(archive) as tar:
            for member in tar:
                path = Path(member.name)
                if member.isfile() and re.match("LICENSE|COPYING|NOTICE|COPYRIGHT|AUTHORS|UNLICENSE",
                                                 path.name, re.I):
                    assert (output / path).read_bytes() == tar.extractfile(member).read(), path
    for name, phrase in [
        ("qrcodegen", "Copyright (c) Project Nayuki"),
        ("futures-channel", "Dmitry Vyukov"),
        ("libm", "Permission to use, copy, modify"),
    ]:
        assert any(phrase in p.read_text() for p in output.glob(f"{name}-*/SOURCE-NOTICES.txt"))
    trunk = Path("scripts/release-notices/trunk-LICENSE-MIT")
    assert (output / trunk.name).read_bytes() == trunk.read_bytes()
    assert (output / "Carlito-OFL.txt").read_bytes() == Path("crates/formats/assets/carlito/OFL.txt").read_bytes()
    assert (output / "rust-standard-library/COPYRIGHT-library.html").stat().st_size
    assert (output / "rust-standard-library/licenses/MIT.txt").stat().st_size
    print(f"Verified locked Studio notices for {len(packages)} third-party packages")

    generator = runpy.run_path("infra/studio-notices.py")
    report = generator["license_report"]()
    # Compare each required permission text, including conjunctive licenses.
    # The standard MIT fallback's placeholder is replaced by authors.
    expected = set()
    for entry in report["licenses"]:
        for use in entry["used_by"]:
            crate = use["crate"]
            key = crate["name"], crate["version"]
            if key in packages:
                expected.add(key)
                assert entry["text"].split("<copyright holders>")[-1].strip() in index, key
    assert expected == packages

    # Removing one zip version must fail even if the other is present.
    removed = max(key for key in packages if key[0] == "zip")
    for entry in report["licenses"]:
        entry["used_by"] = [u for u in entry["used_by"]
                            if (u["crate"]["name"], u["crate"]["version"]) != removed]
    with tempfile.TemporaryDirectory() as tmp:
        try:
            generator["package"](Path(tmp) / "missing", report, generator["web_dependencies"]())
        except ValueError as error:
            assert str(removed) in str(error), error
            print(f"Rejected incomplete report: {removed}")
        else:
            raise AssertionError("missing zip notice accepted")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without Python optimization")
    verify(Path(sys.argv[1]))

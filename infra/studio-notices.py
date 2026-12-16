"""Build the hosted Studio notices from the Web build's locked Cargo sources."""

import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile


TARGET = "wasm32-unknown-unknown"
MANIFEST = "crates/web/Cargo.toml"


def web_dependencies():
    # Walk the normal target edges, not the entire native + web workspace
    # lockfile. Proc macros and their host-only subtrees aren't shipped.
    tree = subprocess.check_output([
        "cargo", "tree", "--locked", "--manifest-path", MANIFEST, "--target", TARGET,
        "--edges", "normal,no-proc-macro", "--prefix", "none", "--format", "{p}",
    ], text=True)
    local = json.loads(subprocess.check_output([
        "cargo", "metadata", "--locked", "--no-deps", "--format-version", "1",
    ]))
    workspace = {(p["name"], p["version"]) for p in local["packages"]}
    packages = set()
    for line in tree.splitlines():
        name, version, *_ = line.split()
        packages.add((name, version.removeprefix("v")))
    return packages - workspace


def license_report():
    with tempfile.TemporaryDirectory() as temp:
        report = Path(temp) / "web.json"
        subprocess.run([
            "cargo-about", "generate", "--locked", "--fail", "--target", TARGET,
            "--manifest-path", MANIFEST, "--config", "scripts/release-licenses.toml",
            "--format", "json", "--output-file", report,
        ], check=True)
        return json.loads(report.read_bytes())


def embedded_notices(root):
    # Some notices exist only in Rust comments, e.g. Nayuki's QR generator,
    # the BSD queue in futures-channel and the individual math routines in libm.
    comments = re.compile(rb"(?m)^[ \t]*/\*[\s\S]*?\*/|(?:^[ \t]*//[^\n]*\n)+")
    marker = re.compile(rb"copyright |permission (?:is hereby granted|to use)|redistribution and use", re.I)
    blocks = set()
    for source in (root / "src").rglob("*.rs"):
        for block in comments.findall(source.read_bytes()):
            if marker.search(block):
                blocks.add(block.rstrip())
    return sorted(blocks)


def package(output, report, required):
    crates = {}
    texts = {}
    for entry in report["licenses"]:
        for usage in entry["used_by"]:
            crate = usage["crate"]
            key = crate["name"], crate["version"]
            if crate["source"] is None or key not in required:
                continue
            text = entry["text"]
            # SPDX's fallback MIT template is not an upstream copyright
            # statement. Attribute the package without inventing a year/owner.
            if entry["id"] == "MIT" and not entry["source_path"]:
                authors = ", ".join(crate["authors"])
                if not authors:
                    raise ValueError(f"Missing MIT attribution for {key}")
                text = text.replace("Copyright (c) <year> <copyright holders>",
                                    f"Package authors: {authors}")
            if not text.strip():
                raise ValueError(f"Empty license for {key}")
            crates[key] = crate
            texts.setdefault((entry["id"], text), set()).add(key)
    missing = required - crates.keys()
    if missing or not required:
        raise ValueError(f"Incomplete Studio license coverage: {sorted(missing)}")

    output.mkdir()
    with (output / "LICENSES.txt").open("w", encoding="utf-8") as index:
        for (name, version), crate in sorted(crates.items()):
            source = Path(crate["manifest_path"]).parent
            dest = output / f"{name}-{version}"
            dest.mkdir()
            print(f"=== {name} {version} ({crate['license']}) ===", file=index)
            print(", ".join(crate["authors"]), crate["repository"] or "", file=index)
            # Retain the original names, attribution and bytes, including
            # secondary licenses such as encoding_rs's WHATWG data license.
            for path in source.rglob("*"):
                if path.is_file() and path.name.upper().startswith(
                    ("LICENSE", "UNLICENSE", "NOTICE", "COPYING", "COPYRIGHT", "AUTHORS")
                ):
                    target = dest / path.relative_to(source)
                    target.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copyfile(path, target)
            if name == "font8x8":
                shutil.copyfile(source / "README.md", dest / "GLYPH-ATTRIBUTION.md")
            blocks = embedded_notices(source)
            if blocks:
                (dest / "SOURCE-NOTICES.txt").write_bytes(b"\n\n".join(blocks) + b"\n")

        for (identifier, text), users in sorted(texts.items()):
            names = ", ".join(f"{n} {v}" for n, v in sorted(users))
            print(f"\n=== {names} ({identifier}) ===\n", file=index)
            print(text, file=index)

    docs = Path(subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip())
    docs /= "share/doc/rust"
    rust = output / "rust-standard-library"
    shutil.copytree(docs / "licenses", rust / "licenses")
    shutil.copyfile(docs / "COPYRIGHT-library.html", rust / "COPYRIGHT-library.html")
    shutil.copy("scripts/release-notices/trunk-LICENSE-MIT", output)
    carlito = Path("crates/formats/assets/carlito/OFL.txt")
    if not carlito.stat().st_size:
        raise ValueError("Empty Carlito copyright and license")
    shutil.copyfile(carlito, output / "Carlito-OFL.txt")


if __name__ == "__main__":
    package(Path(sys.argv[1]), license_report(), web_dependencies())

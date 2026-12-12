#!/usr/bin/env python3
"""Regenerate the three redistributable F03 test-only subsets with fontTools 4.69.1."""

from hashlib import sha256
from pathlib import Path
from sys import argv

from fontTools import subset
from fontTools.ttLib import TTFont


def create(source, digest, region, face, codepoints, extension, weight="Regular"):
    if sha256(source.read_bytes()).hexdigest() != digest:
        raise ValueError(f"Source font does not match the retained digest: {source}")
    font = TTFont(source, fontNumber=face, recalcTimestamp=False)
    options = subset.Options()
    options.hinting = False
    options.layout_features = ["*"]
    options.name_IDs = [0, 5, 13, 14]
    options.name_languages = ["*"]
    subsetter = subset.Subsetter(options=options)
    subsetter.populate(unicodes=codepoints)
    subsetter.subset(font)
    family = f"Vellum F03 {region}"
    postscript = f"VellumF03{region}"
    for name_id, value in {1: family, 2: weight, 3: postscript, 4: family, 6: postscript}.items():
        font["name"].setName(value, name_id, 3, 1, 0x409)
    if "CFF " in font:
        cff = font["CFF "].cff
        cff.fontNames[0] = postscript
        cff.topDictIndex[0].FullName = family
        cff.topDictIndex[0].FamilyName = family
    destination = Path(__file__).parent / "fonts" / f"{postscript}.{extension}"
    font.save(destination)
    print(f"{sha256(destination.read_bytes()).hexdigest()}  {destination.name}")


if __name__ == "__main__":
    if argv[1:2] == ["--bold"]:
        create(
            Path(argv[2]), "1df075a380fc7cb898acf64c1f7b3b4dd780de3caa860178bf929de35817a913",
            "LatinBold", -1, {*range(0x20, 0x7F), 0xE9, 0x301, 0x2014}, "ttf", "Bold",
        )
        raise SystemExit
    latin, arabic, cjk = map(Path, argv[1:])
    create(
        latin, "478c558ea716033cd60c03438f628dfa75694dcf6b5f6d505a2f05fd2b4f3823",
        "Latin", -1, {*range(0x20, 0x7F), 0xE9, 0x301, 0x2014}, "ttf",
    )
    create(
        arabic, "bdff3e5659d67e67def05b33f749683b9376ae819d65d3dd62ac4640b3aaef48",
        "Arabic", -1, {0x20, 0x627, 0x631, 0x642, 0x644, 0x645, 0x64E}, "ttf",
    )
    create(
        cjk, "b76b0433203017ca80401b2ee0dd69350349871c4b19d504c34dbdd80541690a",
        "Han", 2, {0x20, 0x7BB1}, "otf",
    )

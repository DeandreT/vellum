"""The 1.9 qualification milestone (v2.0.0-rc.N) and v2.0.0 only."""

import argparse
import datetime as dt
import hashlib
import itertools
import json
import os
import re
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zipfile
from pathlib import Path

REPO = "DeandreT/vellum"
STABLE = "v2.0.0"
RC = r"v2\.0\.0-rc\.(0|[1-9][0-9]*)"
ROOT = Path(__file__).resolve().parents[1]
HEX = r"[0-9a-f]{64}"
COMMIT = r"[0-9a-f]{40}"
IMAGES = ("vellum-service", "vellum-operations")
CASE_ROW = re.compile(r"^\| `([\w-]+)` \|", re.MULTILINE)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def exact(obj, keys):
    require(isinstance(obj, dict) and obj.keys() == set(keys), f"expected fields: {keys}")


def unique(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs), "duplicate JSON key")
    return obj


def parse(data):
    return json.loads(data, object_pairs_hook=unique)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def fingerprint(obj):
    return digest(json.dumps(obj, sort_keys=True, separators=(",", ":")).encode())


def check(pattern, value):
    require(isinstance(value, str) and re.fullmatch(pattern, value), f"invalid value: {value!r}")
    return value


def text(value):
    check(r"\S(?:[^\r\n]*\S)?", value)
    require(value.lower() not in {"unknown", "missing", "partial", "blocked", "none", "tbd",
                                  "skip", "skipped", "n/a", "todo", "-", "failed"}, "unresolved field")


def instant(value):
    check(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ", value)
    when = dt.datetime.fromisoformat(value)
    require(when <= dt.datetime.now(dt.UTC), "future evidence")
    return when


def command(*args):
    return subprocess.check_output(args, cwd=ROOT)


def git(*args):
    return command("git", *args).decode().strip()


def api(path):
    return parse(command("gh", "api", f"repos/{REPO}/{path}"))


def policy():
    matrix = (ROOT / "QUALIFICATION.md").read_text()
    cases = CASE_ROW.findall(matrix)
    require(len(cases) == len(set(cases)) == 39, "review matrix revision and policy")
    variants = {}
    for line in (ROOT / "qualification/variants.txt").read_text().splitlines():
        if not line or line.startswith("#"):
            continue
        case, *patterns = line.split()
        require(case not in variants and patterns, f"bad policy row {case}")
        variants[case] = set()
        for pattern in patterns:
            for axes in itertools.product(*(axis.split("/") for axis in pattern.split(":"))):
                family = ":".join(axes)
                require(family not in variants[case], f"duplicate family {family}")
                variants[case].add(family)
    exact(variants, cases)
    return sorted(f"{case}/{family}" for case in cases for family in variants[case])


def revisions():
    return {path: git("rev-parse", f"HEAD:{path}") for path in (
        "QUALIFICATION.md", "qualification/FIXTURES.md", "qualification/AUDIT.md",
        "qualification/variants.txt", "qualification/fixtures", "qualification/f03",
        "examples", "integrations/fixtures")}


def names(tag):
    return [f"vellum-{tag}-{suffix}" for suffix in
            ("linux-x86_64.tar.gz", "web.tar.gz", "windows-x86_64.zip")]


def identity(tag, commit):
    ref = f"refs/tags/{tag}"
    return {"ref": ref, "commit": check(COMMIT, commit), "archives": names(tag),
            "signer": f"https://github.com/{REPO}/.github/workflows/release.yml@{ref}"}


def profile_template():
    profile = dict.fromkeys(("owner", "edition", "workflow", "environment", "inputs_sha256",
                             "path_sha256", "evidence", "expected"), "")
    return {key: {"default": profile.copy()} for key in policy()}


def template(tag, commit):
    check(RC, tag)
    return {"candidate": identity(tag, commit), "revisions": revisions(), "frozen_at": "",
            "prerequisites": {}, "appendix": {}, "images": dict.fromkeys(IMAGES),
            "profiles": profile_template()}


def planning_inventory(commit):
    """Index the tracked evidence beside minimum families, never as cell results."""
    profiles = profile_template()
    cases = {}
    for number, line in enumerate((ROOT / "QUALIFICATION.md").read_text().splitlines(), 1):
        match = CASE_ROW.match(line)
        if not match:
            continue
        fields = [field.strip() for field in line.split("|")[1:-1]]
        require(len(fields) == 5 and all(fields), f"incomplete matrix row at line {number}")
        _, capability, inputs, criterion, evidence = fields
        cases[match[1]] = {
            "matrix_line": number, "capability": capability, "inputs": inputs,
            "criterion": criterion, "row_evidence_only": evidence,
        }
    exact(cases, {family.split("/")[0] for family in profiles})
    return {"scope": "planning only; no profile results or release decision",
            "source": commit, "revisions": revisions(), "cases": cases, "profiles": profiles}


def receipt(record, earliest=None, latest=None):
    exact(record, ("owner", "utc", "reference", "sha256", "result"))
    text(record["owner"])
    check(r"https://[^\s#]+(?:#\S+)?", record["reference"])
    check(HEX, record["sha256"])
    require(record["result"] == "pass", "non-passing receipt")
    when = instant(record["utc"])
    require(not earliest or when >= earliest, "stale receipt")
    require(not latest or when <= latest, "receipt after decision")


def freeze(doc, tag, commit):
    expected = template(tag, commit)
    exact(doc, expected)
    for key in ("candidate", "revisions"):
        require(doc[key] == expected[key], f"wrong {key}")
    frozen = instant(doc["frozen_at"])
    for key in ("prerequisites", "appendix"):
        receipt(doc[key], latest=frozen)
    exact(doc["images"], IMAGES)
    for image in doc["images"].values():
        exact(image, ("digest", "source", "registry", "verification"))
        check(r"sha256:" + HEX, image["digest"])
        check(COMMIT, image["source"])
        check(r"[a-z0-9]+\.azurecr\.io", image["registry"])
        receipt(image["verification"], latest=frozen)
    require(len({(i["source"], i["registry"]) for i in doc["images"].values()}) == 1,
            "OCI pair must share deployment source and registry")
    exact(doc["profiles"], expected["profiles"])
    cells = {}
    for family, profiles in doc["profiles"].items():
        require(isinstance(profiles, dict) and profiles, f"missing profile for {family}")
        for variant, profile in profiles.items():
            check(r"[a-zA-Z0-9][\w.-]*", variant)
            text(variant)
            require(variant.lower() != "default", f"placeholder profile: {family}")
            exact(profile, expected["profiles"][family]["default"])
            for value in profile.values():
                text(value)
            for key in ("inputs_sha256", "path_sha256"):
                check(HEX, profile[key])
            check(r"https://[^\s#]+", profile["evidence"])
            cells[f"{family}/{variant}"] = profile
    return cells


def evaluate(doc, inventory, intake, previous=None):
    candidate = inventory["candidate"]
    cells = freeze(inventory, candidate["ref"].split("/")[-1], candidate["commit"])
    exact(doc, ("inventory_sha256", "intake", "results", "approval", "candidate_sha256"))
    require(doc["inventory_sha256"] == fingerprint(inventory), "stale freeze")
    require(doc["intake"] == intake, "wrong source, artifact or intake")
    require(doc["candidate_sha256"] == (fingerprint(previous) if previous else None),
            "wrong candidate decision")
    require(intake["source"] == (identity(STABLE, intake["source"]["commit"]) if previous
                                 else candidate), "wrong track")
    start = instant(intake["available_at"])
    require(start >= instant(inventory["frozen_at"]), "late freeze")
    receipt(doc["approval"], earliest=start)
    end = instant(doc["approval"]["utc"])
    exact(doc["results"], cells)
    # A new binding or timestamp cannot turn an old retained receipt into
    # a new execution. Compare across cells as well as across release stages.
    references, digests = set(), set()

    def retain(record):
        require(record["reference"] not in references and record["sha256"] not in digests,
                "reused execution evidence")
        references.add(record["reference"])
        digests.add(record["sha256"])

    if previous:
        for prior in previous["results"].values():
            retain(prior["run"])
    for cell, profile in cells.items():
        result = doc["results"][cell]
        exact(result, ("binding", "run", "equivalence"))
        binding = fingerprint([cell, profile, doc["inventory_sha256"], intake])
        require(result["binding"] == binding, f"stale or transplanted receipt: {cell}")
        run = result["run"]
        receipt(run, earliest=start, latest=end)
        require(run["owner"] == profile["owner"] and
                run["reference"].startswith(profile["evidence"].rstrip("/") + "/"),
                f"wrong evidence scope: {cell}")
        retain(run)
        if result["equivalence"] is not None:
            # Only carry an unchanged tested runtime with an explicit comparison;
            # installation, supply and scope always need new execution.
            require(previous and cell.startswith("11-LB/") and
                    cell.split("/")[1] in ("chromium", "firefox"), "must rerun this cell")
            eq = result["equivalence"]
            exact(eq, ("candidate_binding", "path_sha256", "comparison"))
            require(eq["candidate_binding"] == previous["results"][cell]["binding"] and
                    eq["path_sha256"] == profile["path_sha256"] and
                    previous["intake"]["web_runtime"] == intake["web_runtime"],
                    "changed tested bytes/path")
            receipt(eq["comparison"], earliest=start, latest=end)
            retain(eq["comparison"])
    return fingerprint(doc)


def file_hash(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def assets(directory, tag, commit):
    archives = names(tag)
    subjects = archives + ["SHA256SUMS"]
    files = subjects + [name + ".sigstore.json" for name in subjects]
    require(sorted(p.name for p in directory.iterdir()) == sorted(files), "unexpected assets")
    hashes = {}
    for name in files:
        path = directory / name
        require(path.is_file() and not path.is_symlink(), "not a regular asset")
        hashes[name] = file_hash(path)
    for name in subjects:
        subprocess.run(["bash", "scripts/verify-release-asset.sh", directory / name,
                        "refs/tags/" + tag, commit], cwd=ROOT, check=True, stdout=sys.stderr)
    lines = (directory / "SHA256SUMS").read_text().splitlines()
    require(sorted(lines) == sorted(f"{hashes[name]}  {name}" for name in archives),
            "wrong manifest")
    components = {}
    with tarfile.open(directory / archives[0]) as linux:
        for name in ("vellum", "vellum-desktop", "vellum-integrations"):
            with linux.extractfile("./" + name) as stream:
                components[name] = hashlib.file_digest(stream, "sha256").hexdigest()
    with zipfile.ZipFile(directory / archives[2]) as windows:
        for name in ("vellum.exe", "vellum-desktop.exe", "vellum-integrations.exe",
                     "Vellum.OleDbBridge.exe"):
            with windows.open(name) as stream:
                components[name] = hashlib.file_digest(stream, "sha256").hexdigest()
    runtime = {}
    with tarfile.open(directory / archives[1]) as web:
        for member in web:
            if member.isdir():
                continue
            require(member.isfile() and member.name not in runtime, "ambiguous web member")
            with web.extractfile(member) as stream:
                runtime[member.name] = hashlib.file_digest(stream, "sha256").hexdigest()
    require("./index.html" in runtime and any(n.endswith(".wasm") for n in runtime),
            "missing studio")
    return {"source": identity(tag, commit), "files": hashes, "components": components,
            "web_runtime": fingerprint(runtime)}


def public(tag, commit):
    release = api("releases/tags/" + tag)
    require(release["tag_name"] == tag and not release["draft"] and
            release["prerelease"] == (tag != STABLE), "wrong release disposition")
    with tempfile.TemporaryDirectory() as temp:
        command("gh", "release", "download", tag, "--repo", REPO, "--dir", temp)
        return {**assets(Path(temp), tag, commit), "available_at": release["published_at"],
                "public_release": release["id"]}


def held(directory, commit, artifact_id):
    info = api("actions/artifacts/" + check(r"[1-9]\d*", artifact_id))
    require(not info["expired"] and info["workflow_run"]["head_sha"] == commit and
            info["name"].startswith("verified-"), "wrong held artifact")
    return {**assets(directory.resolve(), STABLE, commit), "available_at": info["created_at"],
            "artifact_id": artifact_id}


def compare_public(hold, downloaded):
    for key in ("source", "files", "components", "web_runtime"):
        require(hold[key] == downloaded[key], f"public substitution: {key}")
    require(instant(downloaded["available_at"]) >= instant(hold["available_at"]),
            "publication predates hold")


def tag_pin(tag, commit):
    ref = api("git/ref/tags/" + tag)["object"]
    require(ref["type"] == "tag", "annotated tag required")
    annotation = api("git/tags/" + ref["sha"])
    require(annotation["tag"] == tag and annotation["object"]["type"] == "commit" and
            annotation["object"]["sha"] == commit, "wrong tag source")
    pins = re.findall(r"^Qualification-SHA256: (.*)$", annotation["message"], re.MULTILINE)
    require(len(pins) == 1, "expected one Qualification-SHA256 trailer")
    return check(HEX, pins[0])


def reviewed(pin):
    # Never load evidence from a PR, dispatch parameter, or workflow workspace.
    path = "release-evidence/" + check(HEX, pin) + ".json"
    data = command("gh", "api", "-H", "Accept: application/vnd.github.raw+json",
                   f"repos/{REPO}/contents/{path}?ref=main")
    doc = parse(data)
    require(fingerprint(doc) == pin, "unapproved decision bytes")
    return doc


def candidate_decision(doc):
    source = doc["intake"]["source"]
    tag = check(RC, source["ref"].removeprefix("refs/tags/"))
    commit = check(COMMIT, source["commit"])
    inventory = reviewed(tag_pin(tag, commit))
    freeze(inventory, tag, commit)
    evaluate(doc, inventory, public(tag, commit))
    return inventory


def track(tag):
    return tag == STABLE or bool(re.fullmatch(RC, tag))


def gate(tag, commit, directory=None, artifact_id=None):
    if not track(tag):
        return
    decision = reviewed(tag_pin(tag, commit))
    if tag != STABLE:
        freeze(decision, tag, commit)
        return
    inventory = candidate_decision(decision)
    candidate = inventory["candidate"]["commit"]
    require(api(f"compare/{candidate}...{commit}")["status"] == "ahead",
            "stable must descend from the candidate")
    if directory is not None:
        approval = reviewed(os.environ["QUALIFIED_STABLE_SHA256"])
        evaluate(approval, inventory, held(directory, commit, artifact_id), decision)


def skeleton(inventory, intake, previous):
    source = inventory["candidate"]
    cells = freeze(inventory, source["ref"].split("/")[-1], source["commit"])
    pin = fingerprint(inventory)
    return {"inventory_sha256": pin, "intake": intake, "approval": {},
            "candidate_sha256": fingerprint(previous) if previous else None,
            "results": {cell: {"binding": fingerprint([cell, profile, pin, intake]),
                               "run": {}, "equivalence": None} for cell, profile in cells.items()}}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("inventory", "template", "freeze", "preflight", "publish",
                                           "prepare", "evaluate", "consume"))
    parser.add_argument("tag", nargs="?")
    parser.add_argument("--document", type=Path)
    parser.add_argument("--directory", type=Path)
    parser.add_argument("--artifact-id")
    args = parser.parse_args()
    tag = args.tag
    if args.action == "inventory":
        if any(value is not None for value in (tag, args.document, args.directory, args.artifact_id)):
            parser.error("inventory takes no tag or release inputs")
        require(not git("status", "--porcelain"), "use a clean source checkout")
        print(json.dumps(planning_inventory(git("rev-parse", "HEAD")), indent=2, sort_keys=True))
        return
    if not tag:
        parser.error("a release tag is required")
    if args.action in ("preflight", "publish") and not track(tag):
        return
    require(track(tag), "not a 2.0 milestone tag")
    commit = git("rev-parse", "HEAD")
    require(not git("status", "--porcelain"), "use a clean tagged source checkout")
    workspace = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]
    require(workspace["package"]["version"] == tag[1:],
            "workspace version mismatch")
    if args.action == "template":
        result = template(tag, commit)
    elif args.action == "freeze":
        result = parse(args.document.read_bytes())
        freeze(result, tag, commit)
    elif args.action in ("preflight", "publish"):
        require(os.environ["GITHUB_SHA"] == commit and os.environ["GITHUB_REF"] == "refs/tags/" + tag,
                "wrong workflow source")
        if args.action == "publish":
            require(args.directory and args.artifact_id, "missing staged files")
            gate(tag, commit, args.directory, args.artifact_id)
        else:
            gate(tag, commit)
        return
    elif args.action == "consume":
        require(tag == STABLE, "expected GA")
        approval = reviewed(os.environ["QUALIFIED_STABLE_SHA256"])
        candidate = reviewed(tag_pin(tag, commit))
        inventory = candidate_decision(candidate)
        evaluate(approval, inventory, approval["intake"], candidate)
        result = public(tag, commit)
        compare_public(approval["intake"], result)
        result["approval_sha256"] = fingerprint(approval)
    else:
        pinned = reviewed(tag_pin(tag, commit))
        previous = None
        if tag == STABLE:
            previous = pinned
            inventory = candidate_decision(previous)
            intake = held(args.directory, commit, args.artifact_id)
        else:
            inventory = pinned
            freeze(inventory, tag, commit)
            intake = public(tag, commit)
        if args.action == "prepare":
            result = skeleton(inventory, intake, previous)
        else:
            result = parse(args.document.read_bytes())
            evaluate(result, inventory, intake, previous)
    print(json.dumps(result, indent=2, sort_keys=True))
    print("Qualification-SHA256:", fingerprint(result), file=sys.stderr)


if __name__ == "__main__":
    main()

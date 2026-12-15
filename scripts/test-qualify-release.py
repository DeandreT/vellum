"""Offline synthetic release. No remote, tags, credentials, signing or CI."""

import copy
import importlib.util
import io
import json
import os
import subprocess
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("gate", Path(__file__).with_name("qualify-release.py"))
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)
RC = "v2.0.0-rc.1"
GA = gate.STABLE
C = "a" * 40
S = "b" * 40
BASE = "https://example.invalid/synthetic"


def date(day):
    return f"2025-01-{day:02}T00:00:00Z"


def receipt(name, day):
    return {"owner": "synthetic", "utc": date(day), "reference": f"{BASE}/{name}",
            "sha256": gate.digest(name.encode()), "result": "pass"}


def inventory():
    doc = gate.template(RC, C)
    doc.update(frozen_at=date(2), prerequisites=receipt("before", 1), appendix=receipt("profiles", 1))
    for name in gate.IMAGES:
        doc["images"][name] = {"source": C, "digest": "sha256:" + gate.digest(name.encode()),
                               "registry": "synthetic.azurecr.io", "verification": receipt(name, 1)}
    for key, profiles in doc["profiles"].items():
        profiles["station-1"] = profiles.pop("default")
        profiles["station-1"].update(owner="synthetic", edition="test", environment="mock",
                                   workflow=key, evidence=BASE, expected="synthetic only",
                                   inputs_sha256="1" * 64, path_sha256="2" * 64)
    return doc


def closed(plan, intake, day, previous=None):
    doc = gate.skeleton(plan, copy.deepcopy(intake), previous)
    for key, row in doc["results"].items():
        row["run"] = receipt(f"{day}/{key}", day)
    doc["approval"] = receipt("review", day)
    return doc


def archive(directory, tag):
    linux, web, windows = gate.names(tag)
    for name, members in [(linux, ("vellum", "vellum-desktop", "vellum-integrations")),
                          (web, ("index.html", "app.wasm"))]:
        with tarfile.open(directory / name, "w:gz") as tar:
            for member in members:
                info = tarfile.TarInfo("./" + member)
                info.size = 4
                tar.addfile(info, io.BytesIO(b"test"))
    with zipfile.ZipFile(directory / windows, "w") as z:
        for name in ("vellum.exe", "vellum-desktop.exe", "vellum-integrations.exe",
                     "Vellum.OleDbBridge.exe"):
            z.writestr(name, b"test")
    (directory / "SHA256SUMS").write_text("".join(
        f"{gate.file_hash(directory / n)}  {n}\n" for n in gate.names(tag)))
    for name in gate.names(tag) + ["SHA256SUMS"]:
        (directory / (name + ".sigstore.json")).write_text("synthetic")


class Inventory(unittest.TestCase):
    def test_untagged_inventory(self):
        original = gate.git

        def git(*args):
            return "" if args[0] == "status" else original(*args)

        with (patch.object(gate.sys, "argv", ["qualify-release.py", "inventory"]),
              patch.object(gate, "git", git),
              patch.object(gate, "api", side_effect=AssertionError("offline only")),
              patch.object(gate.sys, "stdout", io.StringIO()) as output,
              patch.object(gate.sys, "stderr", io.StringIO()) as error):
            gate.main()
        report = gate.parse(output.getvalue())
        self.assertNotIn("Qualification-SHA256", error.getvalue())
        self.assertEqual(report["profiles"], gate.template(RC, C)["profiles"])
        self.assertIn("1.0.0", report["cases"]["BASE-L"]["row_evidence_only"])
        for family in ("14-MEDIA/hardware:600dpi", "16-RESTORE/azure:blob",
                       "15-DB/windows:oledb-msoledbsql19:wms"):
            self.assertEqual(report["profiles"][family]["default"]["evidence"], "")
        with self.assertRaises(ValueError):
            gate.freeze(report, RC, C)

    def test_incomplete_sources(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            matrix = (gate.ROOT / "QUALIFICATION.md").read_text()
            variants = (gate.ROOT / "qualification/variants.txt").read_text()
            (root / "qualification").mkdir()
            with patch.object(gate, "ROOT", root):
                (root / "qualification/variants.txt").write_text(variants)
                lines = matrix.splitlines()
                index = next(i for i, line in enumerate(lines) if line.startswith("| `11-WPKG`"))
                lines[index] = lines[index].rsplit("|", 2)[0] + "|  |"
                (root / "QUALIFICATION.md").write_text("\n".join(lines))
                with self.assertRaisesRegex(ValueError, "incomplete matrix row"):
                    gate.planning_inventory(C)
                (root / "QUALIFICATION.md").write_text(matrix)
                (root / "qualification/variants.txt").write_text("\n".join(
                    line for line in variants.splitlines() if not line.startswith("14-MEDIA ")))
                with self.assertRaisesRegex(ValueError, "expected fields"):
                    gate.planning_inventory(C)


class Synthetic(unittest.TestCase):
    def setUp(self):
        self.plan = inventory()
        self.download = {"source": gate.identity(RC, C), "available_at": date(3),
                         "public_release": 5, "files": {"web": "a" * 64}, "web_runtime": "b" * 64}
        self.rc = closed(self.plan, self.download, 4)
        self.held = {"source": gate.identity(GA, S), "available_at": date(5),
                     "artifact_id": "123", "files": {"web": "c" * 64}, "web_runtime": "b" * 64}
        self.ga = closed(self.plan, self.held, 6, self.rc)

    def maintainer(self, action, doc):
        """Invoke the actual CLI parser and file intake with synthetic upstreams."""
        tag, commit = (RC, C) if action == "freeze" else (GA, S)
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "decision.json"
            path.write_text(json.dumps(doc))
            args = ["qualify-release.py", action, tag, "--document", str(path),
                    "--artifact-id", "123", "--directory", tmp]
            original = gate.git

            def git(*argv):
                if argv[0] == "status":
                    return ""
                return commit if argv == ("rev-parse", "HEAD") else original(*argv)

            with (patch.object(gate.sys, "argv", args), patch.object(gate, "git", git),
                  patch.object(gate.tomllib, "loads", return_value={
                      "workspace": {"package": {"version": tag[1:]}}}),
                  patch.object(gate, "tag_pin", return_value=gate.fingerprint(self.rc)),
                  patch.object(gate, "reviewed", return_value=self.rc),
                  patch.object(gate, "candidate_decision", return_value=self.plan),
                  patch.object(gate, "held", return_value=self.held),
                  patch.object(gate.sys, "stdout", io.StringIO()) as output):
                gate.main()
                self.assertEqual(json.loads(output.getvalue()), doc)

    def test_complete_and_exact_equivalence(self):
        self.maintainer("freeze", self.plan)
        self.maintainer("evaluate", self.ga)
        gate.evaluate(self.rc, self.plan, self.download)
        key = "11-LB/firefox/station-1"
        self.ga["results"][key]["equivalence"] = {
            "candidate_binding": self.rc["results"][key]["binding"],
            "path_sha256": "2" * 64, "comparison": receipt("runtime", 6)}
        self.maintainer("evaluate", self.ga)
        self.rc["intake"]["web_runtime"] = "7" * 64
        self.ga["candidate_sha256"] = gate.fingerprint(self.rc)
        with self.assertRaisesRegex(ValueError, "tested bytes/path"):
            gate.evaluate(self.ga, self.plan, self.held, self.rc)

    def test_studio_form_authoring(self):
        self.maintainer("freeze", self.plan)
        gate.evaluate(self.rc, self.plan, self.download)
        self.maintainer("evaluate", self.ga)
        for platform in ("windows", "linux", "chromium", "firefox"):
            family = f"13-FORM/{platform}:studio-form-author"
            key = family + "/station-1"
            operator = (f"{platform}:restricted-desktop" if platform in ("windows", "linux")
                        else "connected:browser")
            with self.subTest(platform=platform):
                missing = copy.deepcopy(self.plan)
                del missing["profiles"][family]
                with self.assertRaisesRegex(ValueError, "expected fields"):
                    self.maintainer("freeze", missing)

                incomplete = copy.deepcopy(self.ga)
                del incomplete["results"][key]
                with self.assertRaisesRegex(ValueError, "expected fields"):
                    self.maintainer("evaluate", incomplete)

                reused = copy.deepcopy(self.ga)
                reused["results"][key]["run"] = self.ga["results"][f"13-FORM/{operator}/station-1"]["run"]
                with self.assertRaisesRegex(ValueError, "reused execution"):
                    self.maintainer("evaluate", reused)

                carried = copy.deepcopy(self.ga)
                carried["results"][key]["equivalence"] = {
                    "candidate_binding": self.rc["results"][key]["binding"],
                    "path_sha256": "2" * 64, "comparison": receipt("comparison", 6)}
                with self.assertRaisesRegex(ValueError, "must rerun this cell"):
                    self.maintainer("evaluate", carried)
                print(f"{family}: omitted freeze/final, operator reuse and carryover refused")

    def test_relabelled_candidate_execution(self):
        key = "11-WUP/windows:rollback/station-1"
        old = self.rc["results"][key]["run"]
        for field in ("reference", "sha256", "both"):
            broken = copy.deepcopy(self.ga)
            run = broken["results"][key]["run"]
            if field == "both":
                run.update(old, utc=date(6))
            else:
                run[field] = old[field]
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, "reused execution"):
                self.maintainer("evaluate", broken)

    def test_incompatible_deployment_and_placeholder(self):
        for change in ({"registry": "other.azurecr.io"}, {"source": S}):
            broken = copy.deepcopy(self.plan)
            broken["images"]["vellum-operations"].update(change)
            with self.assertRaisesRegex(ValueError, "OCI pair"):
                self.maintainer("freeze", broken)
        profiles = self.plan["profiles"]["14-RFID/hardware:rfid"]
        profiles["default"] = profiles.pop("station-1")
        with self.assertRaisesRegex(ValueError, "placeholder profile"):
            self.maintainer("freeze", self.plan)

    def test_policy_and_receipt_refusals(self):
        for family in ("14-MEDIA/hardware:600dpi", "15-DB/windows:oledb-msoledbsql19:wms",
                       "20-STATE/windows-agent:rollback", "16-RESTORE/azure:blob",
                       "12-BLANK/firefox"):
            broken = copy.deepcopy(self.plan)
            del broken["profiles"][family]
            with self.subTest(family=family), self.assertRaises(ValueError):
                gate.freeze(broken, RC, C)
        with self.assertRaises(ValueError):
            gate.parse('{"cell":"pass","cell":"partial"}')
        with self.assertRaises(ValueError):
            gate.freeze(self.plan, RC, S)
        broken = copy.deepcopy(self.plan)
        broken["revisions"]["qualification/FIXTURES.md"] = "e" * 40
        with self.assertRaises(ValueError):
            gate.freeze(broken, RC, C)
        key = "20-STATE/windows:interrupted/station-1"
        for status in ("partial", "failed", "skipped", "blocked", "unknown", "issue closed"):
            broken = copy.deepcopy(self.rc)
            broken["results"][key]["run"]["result"] = status
            with self.subTest(status=status), self.assertRaises(ValueError):
                gate.evaluate(broken, self.plan, self.download)
        for change in (lambda d: d["results"].pop(key),
                       lambda d: d["results"].update(extra={}),
                       lambda d: d["results"][key]["run"].update(utc=date(1)),
                       lambda d: d["results"][key].update(binding="0" * 64),
                       lambda d: d["intake"]["files"].update(web="0" * 64),
                       lambda d: d["intake"]["source"].update(commit=S)):
            broken = copy.deepcopy(self.rc)
            change(broken)
            with self.assertRaises(ValueError):
                gate.evaluate(broken, self.plan, self.download)

    def test_normal_promotion_boundaries(self):
        pins = {RC: gate.fingerprint(self.plan), GA: gate.fingerprint(self.rc)}
        records = {gate.fingerprint(d): d for d in (self.plan, self.rc, self.ga)}
        with (patch.object(gate, "reviewed", side_effect=records.__getitem__),
              patch.object(gate, "tag_pin", side_effect=lambda tag, _: pins[tag]),
              patch.object(gate, "public", return_value=self.download),
              patch.object(gate, "held", return_value=self.held),
              patch.object(gate, "api", return_value={"status": "ahead"}),
              patch.dict(os.environ, {k: v for k, v in os.environ.items() if k.upper() in {"PATH", "SYSTEMROOT"}}, clear=True)):
            gate.gate(RC, C)
            gate.gate(GA, S)
            with self.assertRaises(KeyError):
                gate.gate(GA, S, Path("dist"), "123")
            os.environ["QUALIFIED_STABLE_SHA256"] = gate.fingerprint(self.ga)
            gate.gate(GA, S, Path("dist"), "123")
            self.held["artifact_id"] = "456"
            with self.assertRaises(ValueError):
                gate.gate(GA, S, Path("dist"), "456")
            del self.rc["results"]["20-SCOPE/frozen-matrix/station-1"]
            with self.assertRaises(ValueError):
                gate.gate(GA, S)

    def test_asset_intake_and_public_substitution(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            archive(directory, GA)
            with patch.object(subprocess, "run") as verify:
                actual = gate.assets(directory, GA, S)
                self.assertEqual(verify.call_count, 4)
                for call in verify.call_args_list:
                    self.assertEqual(call.args[0][-2:], ["refs/tags/" + GA, S])
                actual.update(available_at=date(5))
                public = copy.deepcopy(actual)
                public.update(available_at=date(6))
                gate.compare_public(actual, public)
                public["files"]["SHA256SUMS.sigstore.json"] = "d" * 64
                with self.assertRaises(ValueError):
                    gate.compare_public(actual, public)
                (directory / gate.names(GA)[0]).write_bytes(b"changed")
                with self.assertRaisesRegex(ValueError, "manifest"):
                    gate.assets(directory, GA, S)

    def test_disposition(self):
        for version, channel in [("0.2.0", "prerelease"), ("0.9.0", "prerelease"),
                                 ("1.0.0", "stable"), ("1.6.0-rc.2", "prerelease")]:
            tag = "v" + version
            self.assertFalse(gate.track(tag))
            gate.gate(tag, C)
            self.assertEqual(gate.command("bash", "scripts/release-version.sh", "--channel",
                                          version, tag).decode().strip(), channel)


if __name__ == "__main__":
    result = unittest.main(verbosity=2, exit=False).result
    if result.testsRun <= len(result.skipped):
        raise SystemExit("No release qualification tests ran")
    raise SystemExit(0 if result.wasSuccessful() else 1)

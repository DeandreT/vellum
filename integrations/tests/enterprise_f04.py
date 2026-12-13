"""Match ERP and MES source records to keyed lookups and recover hidden receipts."""

import argparse
from contextlib import closing
import hashlib
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest
import uuid
import xml.etree.ElementTree as ET

import wms_contract as wms
from conditional_cartons import CartonHandler
from workflow_contract import run_headless


class Enterprise(wms.CliTest):
    setUp = wms.Contract.setUp
    cleanup_fixture = wms.Contract.cleanup_fixture

    def test_erp_item(self):
        self.check_feed("erp-item", ["000042", "009999"], {
            "item_id": ("text", "000042"), "title": ("text", "Café"),
            "gtin": ("text", "00012345600012"), "weight_grams": ("integer", 125),
            "active": ("boolean", True),
        }, ["ERP ITEM", "ITEM 000042", "Café", "GTIN 00012345600012", "WEIGHT (g) 125", "ACTIVE true"])

    def test_mes_order(self):
        self.check_feed("mes-order", ["WO-0107", "WO-0109"], {
            "order_id": ("text", "WO-0107"), "item_id": ("text", "000042"),
            "carton_id": ("text", "CARTON-0042"), "station": ("text", "CAPTURE-1"),
            "due": ("date", "2026-02-03"),
        }, ["MES WORK ORDER", "ORDER WO-0107", "ITEM 000042", "CARTON CARTON-0042",
            "STATION CAPTURE-1", "DUE 2026-02-03"])

    def render_label(self, package, snapshot, data, lines):
        record = snapshot.with_suffix(".data.json")
        record.write_text(json.dumps(data), encoding="utf-8")
        outputs = {}
        for fmt in ("svg", "zpl"):
            path = snapshot.with_suffix("." + fmt)
            result = subprocess.run(
                [RENDERER, "compile", package, "-f", fmt, "--dpi", "203", "--data", record, "-o", path],
                capture_output=True, timeout=20,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertNotIn(b"raster_glyph", result.stderr)
            report = json.loads(result.stdout)
            self.assertLess(path.stat().st_size, 1024 * 1024)
            raw = path.read_bytes()
            self.assertTrue(raw)
            self.assertEqual(report["sha256"], hashlib.sha256(raw).hexdigest())
            outputs[fmt] = raw
        svg = ET.fromstring(outputs["svg"])
        # Mapped submission checks the page size even after successful publication.
        self.assertEqual((svg.get("width"), svg.get("height")), ("101.6mm", "152.4mm"))
        self.assertIn(b"^PW812^LL1218^", outputs["zpl"][:128])
        self.assertEqual([node.text for node in svg.iter("{http://www.w3.org/2000/svg}text")], lines)
        return outputs

    def check_feed(self, feed, ids, fields, lines):
        source = wms.FIXTURE / f"{feed}.json"
        mapping = json.loads(source.read_bytes())["routes"][0]["mapping"]
        key = uuid.uuid5(uuid.UUID(mapping["source_id"]), ids[0])
        self.fixture.RequestHandlerClass = CartonHandler
        self.fixture.masked = str(key)
        self.fixture.deferred = None
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            database = root / "f04.db"
            with closing(sqlite3.connect(database)) as db:
                db.executescript((wms.FIXTURE / "erp-wms-mes.sql").read_text(encoding="utf-8"))
            lookup = root / "lookup.json"
            lookup.write_bytes(subprocess.check_output([
                sys.executable, wms.ROOT / "integrations/examples/lookup_workflow.py",
                database, feed, *ids,
            ], timeout=10))
            direct, keyed = root / "direct.json", root / "keyed.json"
            package = root / f"{feed}.vpack"
            run_headless(RENDERER, ("package", wms.ROOT / f"examples/{feed}.vellum", "-o", package))
            rendered = []
            expected = {k: {"type": kind, "value": v} for k, (kind, v) in fields.items()}
            for plan, snapshot in ((source, direct), (lookup, keyed)):
                valid, invalid = self.run_cli("prepare-workflow", "--snapshot", snapshot, plan, code=2)
                self.assertEqual(valid["status"], "prepared")
                self.assertEqual(valid["data"], expected)
                self.assertEqual(valid["idempotency_key"], str(key))
                self.assertEqual(invalid["status"], "invalid_record")
                self.assertEqual(invalid["item_id"], ids[1])
                self.assertNotIn("data", invalid)
                rendered.append(self.render_label(package, snapshot, valid["data"], lines))
            self.assertEqual(rendered[0], rendered[1])
            self.assertEqual(self.fixture.requests, [])
            original = root / "first.jsonl"
            first = self.run_cli("submit-workflow", "--retained", "--reports", original, direct, code=2)
            saved = original.read_bytes()
            self.assertEqual([json.loads(line) for line in saved.splitlines()], first)
            self.assertEqual([r["item_id"] for r in first], ids)
            self.assertEqual([r["status"] for r in first], ["unconfirmed", "invalid_record"])
            self.assertEqual(first[0]["http_status"], 503)
            self.assertEqual(first[0]["idempotency_key"], str(key))
            request = self.fixture.requests[0]
            self.assertEqual(self.fixture.requests, [request] * 3)
            self.assertEqual(set(self.fixture.jobs), {key})
            payload, job = self.fixture.jobs[key]
            self.assertEqual(payload["data"], expected)
            self.fixture.masked = None

            # Cross-check the same bound queries through the native read-only client.
            config = root / "mapping.json"
            config.write_text(json.dumps(mapping), encoding="utf-8")
            for index, identifier in enumerate(ids):
                result, = self.run_cli(
                    "submit-sqlite", "--mapping", config, "--query", wms.FIXTURE / f"{feed}.sql",
                    "--param", f"{mapping['item_key_column']}={identifier}", database,
                    code=2 if index else 0,
                )
                self.assertEqual(result["item_id"], identifier)
                if index:
                    self.assertEqual(result["status"], "invalid_record")
                else:
                    self.assertTrue(result["replayed"])
                    self.assertEqual(result["job_id"], job)

            database.unlink()
            receipts = root / "sdk.jsonl"
            retry = subprocess.run([SDK, keyed, receipts], env=self.env, capture_output=True, timeout=12)
            self.assertEqual(retry.returncode, 2, retry.stderr)
            self.assertEqual(receipts.read_bytes(), retry.stdout)
            recovered, invalid = [json.loads(line) for line in retry.stdout.splitlines()]
            self.assertEqual([recovered["item_id"], invalid["item_id"]], ids)
            self.assertEqual([recovered["row"], invalid["row"]], [1, 2])
            self.assertEqual(recovered["status"], "submitted")
            self.assertTrue(recovered["replayed"])
            self.assertEqual(recovered["job_id"], job)
            self.assertEqual(recovered["idempotency_key"], str(key))
            self.assertEqual(invalid["status"], "invalid_record")
            self.assertTrue(invalid["error"])
            self.assertEqual(self.fixture.requests, [request] * 5)
            self.assertEqual(self.fixture.jobs, {key: (payload, job)})
            self.assertEqual(original.read_bytes(), saved)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("client", type=Path)
    parser.add_argument("sdk", type=Path)
    parser.add_argument("renderer", type=Path)
    args = parser.parse_args()
    wms.BINARY = args.client.resolve()
    SDK = args.sdk.resolve()
    RENDERER = args.renderer.resolve()
    unittest.main(argv=[__file__], verbosity=2)

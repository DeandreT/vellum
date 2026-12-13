#!/usr/bin/env python3
"""Run the actual CLI against a disposable jobs HTTP contract fixture."""

import argparse
import copy
import csv
from datetime import date
import http.server
import io
import json
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
import tempfile
import threading
import unittest
import urllib.parse
import uuid
import xml.etree.ElementTree as ET
import zipfile

from f07_source import manifests as f07_manifests


ROOT = Path(__file__).resolve().parents[2]
FIXTURE = ROOT / "integrations" / "fixtures"
MAPPING = FIXTURE / "wms-cartons.mapping.json"
BATCH = FIXTURE / "wms-cartons.csv"
LOOKUP = FIXTURE / "carton-lookup.sql"
LOOKUP_MAPPING = FIXTURE / "carton-lookup.mapping.json"
TOKEN = "synthetic-integration-operator"
SOURCE_TOKEN = "synthetic-feed-only"
TENANT = "10000000-0000-4000-8000-000000000001"
JOBS = f"/v1/tenants/{TENANT}/jobs"
CARTON_SHA256 = "c1a4c094c537d80ac46ba6624a174f3c8d501fe665a63eafcd2ea8a6411f7ed2"
TYPED_CARTON = {
    "carton_id": "CARTON-0042", "item_id": "000042", "title": "Café\u00a0\t箱",
    "gtin": "00012345600012", "active": "true", "sscc": "000123456789012343",
    "lot": "L0042", "units": "2", "total_grams": "250", "order_id": "WO-0107",
    "station": "CAPTURE-1", "due": "2026-02-03", "copies": "1",
}


def write_carton_workbook(path, records, shared_count=None, *, shared_path="xl/sharedStrings.xml",
                          split_row=False, crossed_coordinate=False, duplicate_coordinate=False):
    sheet = ET.Element("worksheet", {"xmlns": "http://schemas.openxmlformats.org/spreadsheetml/2006/main"})
    rows = ET.SubElement(sheet, "sheetData")
    for number, source in enumerate([list(TYPED_CARTON), *records], start=1):
        row = ET.SubElement(rows, "row", {"r": str(number)})
        for index, value in enumerate(source):
            if value is None:
                continue
            coordinate = f"{chr(ord('A') + index)}{number}"
            cell = ET.SubElement(row, "c", {"r": coordinate})
            if isinstance(value, str):
                cell.set("t", "inlineStr")
                ET.SubElement(ET.SubElement(cell, "is"), "t").text = value
                continue
            if isinstance(value, bool):
                cell.set("t", "b")
                value = int(value)
            elif isinstance(value, date):
                cell.set("s", "1")
                value = (value - date(1899, 12, 30)).days
            elif isinstance(value, tuple):
                formula, value = value
                ET.SubElement(cell, "f").text = formula
            ET.SubElement(cell, "v").text = str(value)

    if split_row:
        original = rows[1]
        duplicate = ET.SubElement(rows, "row", {"r": original.attrib["r"]})
        for cell in list(original)[6:]:
            original.remove(cell)
            duplicate.append(cell)
    if crossed_coordinate:
        rows[1][0].set("r", "A3")

    with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_DEFLATED) as package:
        package.writestr("[Content_Types].xml", """
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>""")
        package.writestr("_rels/.rels", """
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="workbook" Target="xl/workbook.xml" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument"/>
</Relationships>""")
        package.writestr("xl/workbook.xml", """
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Cartons" sheetId="1" r:id="sheet"/></sheets>
</workbook>""")
        package.writestr("xl/_rels/workbook.xml.rels", """
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="sheet" Target="worksheets/sheet1.xml" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet"/>
</Relationships>""")
        package.writestr("xl/styles.xml", """
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <cellXfs count="2"><xf numFmtId="0"/><xf numFmtId="14"/></cellXfs>
</styleSheet>""")
        sheet_xml = ET.tostring(sheet, encoding="utf-8")
        if duplicate_coordinate:
            sheet_xml = sheet_xml.replace(b'r="A2"', b'r="A2" r="A3"', 1)
        package.writestr("xl/worksheets/sheet1.xml", sheet_xml)
        if shared_count is not None:
            package.writestr(shared_path, f'<sst uniqueCount="{shared_count}"><si><t>x</t></si></sst>')


class JobsFixture(http.server.HTTPServer):
    def __init__(self):
        super().__init__(("127.0.0.1", 0), JobsHandler)
        self.jobs = {}
        self.requests = []
        self.instance_receipts = {}
        self.drop_first_receipt = False
        self.deny_replay = False
        self.defer_first = False
        self.fail_first = False
        self.feed_mode = "complete"
        self.feed_requests = []
        self.expected_snapshot = None
        self.snapshots_at_submission = []
        self.soap_response = b""
        self.soap_requests = []


class JobsHandler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def reply(self, status, value, headers=None):
        body = json.dumps(value).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        for name, value in (headers or {}).items():
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(body)

    def authorized(self):
        if self.headers.get("Authorization") == f"Bearer {TOKEN}":
            return True
        self.reply(401, {})
        return False

    def do_POST(self):
        if self.path == "/synthetic-soap-export":
            self.reply_soap()
            return
        if not self.authorized():
            return
        if self.path != JOBS:
            self.reply(404, {})
            return
        if self.server.expected_snapshot is not None:
            path = self.server.expected_snapshot
            self.server.snapshots_at_submission.append(path.read_bytes() if path.exists() else None)
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        data = json.loads(raw)
        key = uuid.UUID(self.headers["Idempotency-Key"])
        self.server.requests.append((key, raw))
        if self.server.defer_first:
            self.server.defer_first = False
            self.reply(429, {}, {"Retry-After": "120"})
            return
        if self.server.fail_first:
            self.server.fail_first = False
            self.reply(503, {}, {"Retry-After": "0"})
            return
        if set(data) not in (
            {"revision_id", "site_id", "printer_id", "data"},
            {"revision_id", "site_id", "printer_id", "production"},
        ):
            self.reply(422, {})
            return
        if key in self.server.jobs:
            old, job = self.server.jobs[key]
            if self.server.deny_replay:
                self.reply(401, {})
            elif old == data:
                self.reply(200, {"job_id": job})
            else:
                self.reply(409, {})
            return

        job = str(uuid.uuid4())
        self.server.jobs[key] = (data, job)
        if self.server.drop_first_receipt:
            self.server.drop_first_receipt = False
            self.connection.shutdown(socket.SHUT_RDWR)
            return
        self.reply(201, {"job_id": job})

    def do_GET(self):
        if self.path.startswith("/synthetic-carton-export"):
            self.reply_feed()
            return
        if not self.authorized():
            return
        for job, instances in self.server.instance_receipts.items():
            if self.path == f"{JOBS}/{job}/instances":
                self.reply(200, instances)
                return
        for data, job in self.server.jobs.values():
            if self.path == f"{JOBS}/{job}":
                route = {name: data[name] for name in ("revision_id", "site_id", "printer_id")}
                self.reply(
                    200,
                    {
                        **route,
                        "job_id": job,
                        "state": "captured",
                        "content_sha256": CARTON_SHA256,
                        "content_length": 544,
                    },
                )
                return
        self.reply(404, {})

    def reply_feed(self):
        self.server.feed_requests.append((self.path, self.headers.get("Authorization")))
        if self.headers.get("Authorization") != f"Bearer {SOURCE_TOKEN}":
            self.reply(401, {})
            return
        if self.server.feed_mode == "redirect":
            self.reply(302, {}, {"Location": "/synthetic-carton-export?redirected"})
            return
        body = BATCH.read_bytes()
        self.send_response(200)
        self.send_header("Content-Type", "text/csv")
        self.send_header("Connection", "close")
        if self.server.feed_mode in ("chunked", "chunked_early_close"):
            self.send_header("Transfer-Encoding", "chunked")
            body = b"%x\r\n" % len(body) + body + b"\r\n0\r\n"
            if self.server.feed_mode == "chunked":
                body += b"\r\n"
        elif self.server.feed_mode == "oversized_length":
            self.send_header("Content-Length", str(64 * 1024 * 1024 + 1))
        elif self.server.feed_mode != "lengthless":
            extra = 64 if self.server.feed_mode == "truncated" else 0
            self.send_header("Content-Length", str(len(body) + extra))
        self.end_headers()
        self.wfile.write(body)

    def reply_soap(self):
        token = self.headers.get("Authorization")
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        self.server.soap_requests.append(
            (token, self.headers.get("Content-Type"), self.headers.get("SOAPAction"), raw)
        )
        if token != f"Bearer {SOURCE_TOKEN}":
            self.reply(401, {})
            return
        body = self.server.soap_response
        self.send_response(200)
        self.send_header("Content-Length", str(len(body) + (40 if self.server.feed_mode == "truncated" else 0)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)


class CliTest(unittest.TestCase):
    def run_cli(self, *args, code, stdin=None, error=None):
        result = subprocess.run(
            [str(BINARY), *map(str, args)],
            env=self.env,
            check=False,
            capture_output=True,
            text=not isinstance(stdin, bytes),
            input=stdin,
            timeout=12,
        )
        self.assertEqual(result.returncode, code, result.stderr)
        if error:
            self.assertIn(error.encode("utf-8") if isinstance(result.stderr, bytes) else error, result.stderr)
        return [json.loads(line) for line in result.stdout.splitlines()]

    def submit(self, *, mapping=MAPPING, batch=BATCH, code=2):
        return self.run_cli("submit-csv", "--mapping", mapping, batch, code=code)


class Contract(CliTest):
    def setUp(self):
        self.fixture = JobsFixture()
        self.worker = threading.Thread(
            target=self.fixture.serve_forever, kwargs={"poll_interval": 0.05}
        )
        self.worker.start()
        self.addCleanup(self.cleanup_fixture)
        self.env = {
            **os.environ,
            "VELLUM_URL": f"http://127.0.0.1:{self.fixture.server_port}",
            "VELLUM_TOKEN": TOKEN,
        }

    def cleanup_fixture(self):
        self.fixture.shutdown()
        self.worker.join()
        self.fixture.server_close()

    def test_cartons_have_stable_jobs_and_typed_source_values(self):
        first = self.submit()
        self.assertEqual([r["item_id"] for r in first], ["000042", "000043", "000044", "000045"])
        self.assertEqual(
            [r["status"] for r in first],
            ["submitted", "invalid_record", "submitted", "invalid_record"],
        )
        self.assertIn("unit_count", first[1]["error"])
        self.assertEqual(first[3]["requested_copies"], 2)
        self.assertIn("exactly one", first[3]["error"])
        self.assertEqual(len(self.fixture.jobs), 2)
        mapping = json.loads(MAPPING.read_text())
        expected_key = uuid.uuid5(uuid.UUID(mapping["source_id"]), "000042")
        self.assertEqual(first[0]["idempotency_key"], str(expected_key))
        request, job = self.fixture.jobs[expected_key]
        self.assertEqual(
            request,
            {
                "data": json.loads((ROOT / "examples" / "carton-data.json").read_text()),
                **{key: mapping[key] for key in ("revision_id", "site_id", "printer_id")},
            },
        )
        later, _ = self.fixture.jobs[uuid.UUID(first[2]["idempotency_key"])]
        self.assertEqual(later["data"]["destination"]["value"], "Synthetic, West")
        self.assertEqual(later["data"]["sscc"]["value"], "000123456789012367")

        status, = self.run_cli("status", "--tenant", TENANT, job, code=0)
        self.assertEqual(status["job_id"], job)
        self.assertEqual(status["state"], "captured")
        self.assertEqual(status["content_length"], 544)

        second = self.submit()
        for slot in (0, 2):
            self.assertFalse(first[slot]["replayed"])
            self.assertTrue(second[slot]["replayed"])
            self.assertEqual(first[slot]["job_id"], second[slot]["job_id"])
            self.assertEqual(first[slot]["idempotency_key"], second[slot]["idempotency_key"])
        self.assertEqual(len(self.fixture.jobs), 2)
        self.assertEqual(self.fixture.requests[:2], self.fixture.requests[2:])

    def test_lost_receipt_reuses_key_and_payload(self):
        self.fixture.drop_first_receipt = True
        result = self.submit()
        self.assertEqual(result[0]["status"], "submitted")
        self.assertTrue(result[0]["replayed"])
        self.assertEqual(len(self.fixture.jobs), 2)
        self.assertEqual(len(self.fixture.requests), 3)
        self.assertEqual(self.fixture.requests[0], self.fixture.requests[1])

    def test_rejected_retry_does_not_hide_earlier_unconfirmed_attempt(self):
        self.fixture.drop_first_receipt = True
        self.fixture.deny_replay = True
        result = self.submit()
        self.assertEqual(result[0]["status"], "unconfirmed")
        self.assertEqual(result[0]["http_status"], 401)
        self.assertEqual(len(self.fixture.jobs), 2)
        self.fixture.deny_replay = False
        self.assertTrue(self.submit()[0]["replayed"])
        self.assertEqual(len(self.fixture.jobs), 2)

    def test_retry_after_handles_deferral_without_losing_other_rows(self):
        self.fixture.defer_first = True
        deferred = self.submit()
        self.assertEqual(deferred[0]["status"], "unconfirmed")
        self.assertEqual(deferred[0]["http_status"], 429)
        self.assertEqual(deferred[0]["retry_after_seconds"], 120)
        self.assertEqual(deferred[2]["status"], "submitted")
        self.assertEqual(len(self.fixture.requests), 2)
        self.fixture.fail_first = True
        retried = self.submit()
        self.assertEqual(retried[0]["attempts"], 2)
        self.assertFalse(retried[0]["replayed"])
        self.assertTrue(retried[2]["replayed"])
        self.assertEqual(self.fixture.requests[0], self.fixture.requests[2])
        self.assertEqual(self.fixture.requests[2], self.fixture.requests[3])

    def test_corrected_rows_and_mapping_rollback(self):
        first = self.submit()
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            source = directory / "corrected.csv"
            lines = BATCH.read_text().splitlines()
            source.write_text("\n".join([lines[0], lines[2].replace("twenty", "20")]) + "\n")
            fixed, = self.submit(batch=source, code=0)
            self.assertEqual(fixed["idempotency_key"], first[1]["idempotency_key"])
            self.assertEqual(len(self.fixture.jobs), 3)

            original = json.loads(MAPPING.read_text())
            changed = copy.deepcopy(original)
            changed.update(mapping_version=2, revision_id=str(uuid.uuid4()))
            revised = directory / "revision-2.json"
            revised.write_text(json.dumps(changed))
            conflicting = self.submit(mapping=revised)
            self.assertEqual(conflicting[0]["mapping_version"], 2)
            self.assertEqual(conflicting[0]["idempotency_key"], first[0]["idempotency_key"])
            self.assertEqual(conflicting[0]["status"], "rejected")
            self.assertEqual(conflicting[0]["http_status"], 409)
            rolled_back = self.submit()
            self.assertEqual(rolled_back[0]["job_id"], first[0]["job_id"])
            self.assertTrue(rolled_back[0]["replayed"])
            self.assertEqual(len(self.fixture.jobs), 3)

    def test_invalid_physical_records_do_not_hide_next_carton(self):
        header, first, _, second, _ = BATCH.read_bytes().splitlines()
        with tempfile.TemporaryDirectory() as temporary:
            source = Path(temporary) / "damaged.csv"
            source.write_bytes(b"\r\n".join([
                b"\xef\xbb\xbf" + header,
                b'"multiline starts',
                first.replace(b"000042", b"000046"),
                b'ends",remaining,data,would,be,invalid,1',
                first,
                b"too,few,columns",
                b"\xff,invalid,utf8,values,here,24,1",
                b"oversized" * 8192 + b',"another multiline field',
                first.replace(b"000042", b"000047"),
                b'ends",remaining,data,would,be,invalid,1',
                second.replace(b"Synthetic, West", b'Synthetic ""West"", DC'),
                b'"unterminated quote',
                first.replace(b"000042", b"000048"),
            ]))
            results = self.submit(batch=source)
        self.assertEqual(
            [row["status"] for row in results],
            ["invalid_record", "submitted", "invalid_record", "invalid_record",
             "invalid_record", "submitted", "invalid_record"],
        )
        self.assertEqual([row["row"] for row in results], [1, 4, 5, 6, 7, 10, 11])
        self.assertIn("quoting", results[0]["error"])
        self.assertIn("UTF-8", results[3]["error"])
        self.assertIn("64 KiB", results[4]["error"])
        self.assertEqual(len(self.fixture.jobs), 2)
        key = uuid.UUID(results[5]["idempotency_key"])
        request, _ = self.fixture.jobs[key]
        self.assertEqual(request["data"]["destination"]["value"], 'Synthetic "West", DC')

    def test_help_does_not_print_service_url_from_environment(self):
        env = {**self.env, "VELLUM_URL": "https://foo:synthetic-password@example.test"}
        result = subprocess.run(
            [str(BINARY), "--help"], env=env, capture_output=True, text=True, timeout=12
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("VELLUM_URL", result.stdout)
        self.assertNotIn("synthetic-password", result.stdout + result.stderr)

    def test_prefixed_quote_rejects_entire_ambiguous_record(self):
        header, first, _, second, _ = BATCH.read_bytes().splitlines()
        with tempfile.TemporaryDirectory() as temporary:
            source = Path(temporary) / "prefixed-quotes.csv"
            source.write_bytes(b"\n".join([
                header,
                b'\xef\xbb\xbf"record begins after unexpected BOM',
                first.replace(b"000042", b"000049"),
                b'ends",remaining,data,would,be,invalid,1',
                first,
                b' "record begins after whitespace',
                second.replace(b"000044", b"000050"),
                b'ends",remaining,data,would,be,invalid,1',
                second,
            ]))
            results = self.submit(batch=source)
        self.assertEqual(
            [(row["row"], row["status"], row["item_id"]) for row in results],
            [(1, "invalid_record", None), (4, "submitted", "000042"),
             (5, "invalid_record", None), (8, "submitted", "000044")],
        )
        self.assertEqual(len(self.fixture.requests), 2)

    def test_sqlite_joins_and_submits_erp_wms_mes_records(self):
        def query(code, identifier, path=LOOKUP):
            return self.run_cli(
                "submit-sqlite", "--mapping", LOOKUP_MAPPING, "--query", path,
                "--param", f"carton_id={identifier}", database, code=code,
            )

        with tempfile.TemporaryDirectory() as temporary:
            database = Path(temporary) / "source.db"
            connection = sqlite3.connect(database)
            try:
                connection.executescript((FIXTURE / "erp-wms-mes.sql").read_text())
            finally:
                connection.close()
            key_lookup, = query(0, "CARTON-0042")
            results = query(2, "")
            self.assertEqual(len(results), 6)
            self.assertEqual(results[0]["job_id"], key_lookup["job_id"])
            self.assertTrue(results[0]["replayed"])
            self.assertEqual(
                [r["status"] for r in results],
                ["submitted", "invalid_record", "invalid_record",
                 "invalid_record", "invalid_record", "submitted"],
            )
            self.assertIn("due", results[2]["error"])
            self.assertIn("units", results[3]["error"])
            self.assertEqual(query(0, "CARTON-'MISSING"), [])

            requests = len(self.fixture.requests)
            query_path = Path(temporary) / "forbidden.sql"
            query_path.write_text("DELETE FROM erp_item WHERE item_id = :carton_id RETURNING *;")
            self.assertEqual(query(1, "000042", query_path), [])
            query_path.write_text("ATTACH DATABASE ':memory:' AS extra;")
            self.assertEqual(query(1, "", query_path), [])
            query_path.write_text(LOOKUP.read_text() + "\nSELECT 1;")
            self.assertEqual(query(1, "CARTON-0042", query_path), [])
            query_path.write_bytes(LOOKUP.read_bytes() + b"\0SELECT 1;")
            self.assertEqual(query(1, "CARTON-0042", query_path), [])
            self.assertEqual(len(self.fixture.requests), requests)
            unchanged, = query(0, "CARTON-0042")
            self.assertEqual(unchanged["job_id"], key_lookup["job_id"])

        request, _ = self.fixture.jobs[uuid.UUID(key_lookup["idempotency_key"])]
        self.assertEqual(request["data"]["item_id"], {"type": "text", "value": "000042"})
        self.assertEqual(request["data"]["gtin"], {"type": "text", "value": "00012345600012"})
        self.assertEqual(request["data"]["title"], {"type": "text", "value": "Café"})
        self.assertEqual(request["data"]["due"], {"type": "date", "value": "2026-02-03"})
        self.assertEqual(request["data"]["active"], {"type": "boolean", "value": True})
        self.assertEqual(request["data"]["weight_grams"], {"type": "integer", "value": 250})
        self.assertEqual(len(self.fixture.jobs), 2)

    def test_json_lines_keeps_typed_data_and_isolates_invalid_events(self):
        entry = {
            "carton_id": "CARTON-0042", "item_id": "000042", "title": "Café",
            "gtin": "00012345600012", "active": True, "sscc": "000123456789012343",
            "lot": "L0042", "units": 2, "total_grams": 250, "order_id": "WO-0107",
            "station": "CAPTURE-1", "due": "2026-02-03", "copies": 1,
        }
        rows = [
            json.dumps(entry),
            json.dumps({**entry, "carton_id": "CARTON-0050", "item_id": 42}),
            '{"carton_id":"CARTON-0051","carton_id":"CARTON-0052"}',
            '{"unterminated":',
            json.dumps({**entry, "carton_id": "CARTON-0053", "due": "2026-02-30"}),
            json.dumps({**entry, "carton_id": "CARTON-0054", "copies": 11}),
            json.dumps({**entry, "carton_id": "CARTON-0055"})[:-1]
                + ',"unmapped":{"duplicated":1,"duplicated":2}}',
            json.dumps({**entry, "carton_id": "CARTON-0056", "unmapped": [1]}),
            json.dumps({**entry, "carton_id": "CARTON-0057", "unmapped": None}),
            json.dumps({**entry, "carton_id": "CARTON-0058", "unmapped": 2**63}),
            json.dumps({**entry, "carton_id": "CARTON-0059", "unmapped": 2**64}),
            json.dumps({**entry, "carton_id": "CARTON-0060", "unmapped": -(2**63) - 1}),
            json.dumps({**entry, "unmapped_decimal": 1.25, "unmapped_integer": -(2**63)}),
        ]
        output = self.run_cli(
            "submit-json-lines", "--mapping", LOOKUP_MAPPING, "-",
            stdin="\n".join(rows), code=2,
        )
        self.assertEqual(
            [r["status"] for r in output],
            ["submitted", "invalid_record", "invalid_record", "invalid_record",
             "invalid_record", "invalid_record", "invalid_record", "invalid_record",
             "invalid_record", "invalid_record", "invalid_record", "invalid_record",
             "submitted"],
        )
        self.assertIn("item_id", output[1]["error"])
        self.assertIn("unique fields", output[2]["error"])
        self.assertIn("due", output[4]["error"])
        self.assertEqual(output[5]["requested_copies"], 11)
        self.assertTrue(output[-1]["replayed"])
        self.assertEqual(output[0]["job_id"], output[-1]["job_id"])
        self.assertEqual(len(self.fixture.requests), 2)
        self.assertEqual(len(self.fixture.jobs), 1)
        request, _ = self.fixture.jobs[uuid.UUID(output[0]["idempotency_key"])]
        self.assertEqual(request["data"]["active"], {"type": "boolean", "value": True})
        self.assertEqual(request["data"]["item_id"], {"type": "text", "value": "000042"})

    def test_http_intake_retains_exact_snapshot_before_submitting(self):
        self.env["VELLUM_SOURCE_TOKEN"] = SOURCE_TOKEN
        self.env["VELLUM_SOURCE_URL"] = self.env["VELLUM_URL"] + "/synthetic-carton-export?site=west"
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "retained.csv"
            self.fixture.expected_snapshot = path
            command = ("submit-http", "--mapping", MAPPING, "--snapshot", path)
            first = self.run_cli(*command, code=2)
            self.assertEqual(path.read_bytes(), BATCH.read_bytes())
            self.assertEqual(self.fixture.snapshots_at_submission, [BATCH.read_bytes()] * 2)
            self.assertEqual([row["status"] for row in first],
                             ["submitted", "invalid_record", "submitted", "invalid_record"])
            self.assertEqual(self.fixture.feed_requests,
                             [("/synthetic-carton-export?site=west", f"Bearer {SOURCE_TOKEN}")])
            self.assertEqual(self.run_cli(*command, code=1), [])
            self.assertEqual(len(self.fixture.feed_requests), 1)
            replay = self.submit(batch=path)
            for item in (0, 2):
                self.assertTrue(replay[item]["replayed"])
                self.assertEqual(replay[item]["job_id"], first[item]["job_id"])
            self.assertEqual(len(self.fixture.jobs), 2)

    def test_http_failures_leave_no_snapshot_or_admitted_items(self):
        self.env["VELLUM_SOURCE_TOKEN"] = SOURCE_TOKEN
        self.env["VELLUM_SOURCE_URL"] = self.env["VELLUM_URL"] + "/synthetic-carton-export"
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            path = directory / "retained.csv"
            command = ("submit-http", "--mapping", MAPPING, "--snapshot", path)
            modes = ("truncated", "redirect", "chunked", "chunked_early_close",
                     "lengthless", "oversized_length")
            for mode in modes:
                with self.subTest(mode=mode):
                    self.fixture.feed_mode = mode
                    self.assertEqual(self.run_cli(*command, code=1), [])
                    self.assertEqual(list(directory.iterdir()), [])
                    self.assertEqual(len(self.fixture.requests), 0)
        self.assertEqual(len(self.fixture.feed_requests), len(modes))

    def test_scheduled_file_retains_only_the_ready_delivery(self):
        import sched

        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            staging = directory / "part.csv"
            ready = directory / "ready.csv"
            snapshot = directory / "retained.csv"
            staging.write_bytes(BATCH.read_bytes())
            command = ("submit-file", "--mapping", MAPPING, "--snapshot", snapshot, ready)
            self.assertEqual(self.run_cli(*command, code=1), [])
            self.assertEqual(self.fixture.requests, [])
            self.assertFalse(snapshot.exists())
            with ready.open("wb") as oversized:
                oversized.truncate(64 * 1024**2 + 1)
            self.assertEqual(self.run_cli(*command, code=1), [])
            self.assertEqual(self.fixture.requests, [])
            self.assertFalse(snapshot.exists())

            results = []
            scheduler = sched.scheduler()
            scheduler.enter(0, 1, staging.replace, argument=(ready,))
            scheduler.enter(0, 2, lambda: results.extend(self.run_cli(*command, code=2)))
            scheduler.run()
            self.assertEqual(snapshot.read_bytes(), BATCH.read_bytes())
            self.assertEqual([row["status"] for row in results],
                             ["submitted", "invalid_record", "submitted", "invalid_record"])
            ready.write_text("different source")
            self.assertEqual(self.run_cli(*command, code=1), [])
            self.assertEqual(len(self.fixture.requests), 2)
            replay = self.submit(batch=snapshot)
            for index in (0, 2):
                self.assertEqual(replay[index]["job_id"], results[index]["job_id"])
                self.assertTrue(replay[index]["replayed"])
            self.assertEqual(snapshot.read_bytes(), BATCH.read_bytes())
            self.assertEqual(self.fixture.requests[:2], self.fixture.requests[2:])

    @unittest.skipUnless(os.environ.get("VELLUM_TEST_SFTP") == "1", "requires disposable OpenSSH")
    def test_sftp_retains_complete_pinned_export_before_submission(self):
        import base64
        import hashlib
        import pwd
        import select
        import shutil

        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            host_key = directory / "host_key"
            client_key = directory / "client_key"
            for key in (host_key, client_key):
                subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", key],
                               check=True, timeout=10)
            host_public = base64.b64decode(host_key.with_suffix(".pub").read_text().split()[1])
            pin = base64.b64encode(hashlib.sha256(host_public).digest()).decode()
            credentials = directory / "authorized"
            credentials.write_bytes(client_key.with_suffix(".pub").read_bytes())
            user = pwd.getpwuid(os.getuid()).pw_name
            with socket.socket() as loopback:
                loopback.bind(("127.0.0.1", 0))
                port = loopback.getsockname()[1]
            config = directory / "sshd_config"
            config.write_text(
                f"ListenAddress 127.0.0.1\nPort {port}\nHostKey {host_key}\n"
                f"PidFile {directory / 'sshd.pid'}\nAuthorizedKeysFile {credentials}\n"
                f"StrictModes no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n"
                f"AllowUsers {user}\nSubsystem sftp internal-sftp -R\n"
            )
            sshd = shutil.which("sshd")
            self.assertIsNotNone(sshd)
            with subprocess.Popen([sshd, "-D", "-e", "-f", config], stderr=subprocess.PIPE) as server:
                try:
                    self.assertTrue(select.select([server.stderr], [], [], 10)[0])
                    self.assertIn(b"Server listening on 127.0.0.1", server.stderr.readline())
                    source = directory / "ready-cartons.csv"
                    snapshot = directory / "retained.csv"
                    command = ("submit-sftp", "--mapping", MAPPING, "--snapshot", snapshot,
                               "--user", user, "--key", client_key, "--host-sha256")
                    url = f"sftp://127.0.0.1:{port}{source.as_posix()}"
                    self.assertEqual(self.run_cli(*command, pin, url, code=1), [])
                    with source.open("wb") as oversized:
                        oversized.truncate(64 * 1024**2 + 1)
                    self.assertEqual(self.run_cli(*command, pin, url, code=1), [])
                    source.write_bytes(BATCH.read_bytes())
                    wrong_pin = base64.b64encode(bytes(32)).decode()
                    self.assertEqual(self.run_cli(*command, wrong_pin, url, code=1), [])
                    self.assertFalse(snapshot.exists())
                    self.assertEqual(self.fixture.requests, [])
                    first = self.run_cli(*command, pin, url, code=2)
                finally:
                    server.terminate()
                    server.wait(timeout=10)

            self.assertEqual(snapshot.read_bytes(), BATCH.read_bytes())
            self.assertEqual(len(self.fixture.requests), 2)
            replay = self.submit(batch=snapshot)
            for index in (0, 2):
                self.assertEqual(first[index]["job_id"], replay[index]["job_id"])
                self.assertTrue(replay[index]["replayed"])
            self.assertEqual(len(self.fixture.jobs), 2)

    def assert_typed_file_record(self, report):
        request, _ = self.fixture.jobs[uuid.UUID(report["idempotency_key"])]
        self.assertEqual(request["data"]["item_id"], {"type": "text", "value": "000042"})
        self.assertEqual(request["data"]["gtin"], {"type": "text", "value": "00012345600012"})
        self.assertEqual(request["data"]["due"], {"type": "date", "value": "2026-02-03"})
        self.assertEqual(request["data"]["title"], {"type": "text", "value": TYPED_CARTON["title"]})

    def test_tsv_keeps_typed_unicode_and_reports_bad_rows_and_conflicting_keys(self):
        output = io.StringIO()
        writer = csv.DictWriter(output, fieldnames=TYPED_CARTON, dialect="excel-tab")
        writer.writeheader()
        writer.writerow(TYPED_CARTON)
        output.write("malformed\tshort\r\n")
        writer.writerow({**TYPED_CARTON, "lot": "different-lot"})
        writer.writerow({**TYPED_CARTON, "carton_id": "CARTON-0043", "due": "2026-02-30"})
        writer.writerow({**TYPED_CARTON, "carton_id": "CARTON-0044"})
        # excel-tab already emits CRLF. Windows text-mode stdin would turn it into CRCRLF.
        payload = output.getvalue().encode("utf-8")
        command = ("submit-tsv", "--mapping", LOOKUP_MAPPING, "-")
        bad_header = payload.replace(b"\r\n", b"\r\r\n", 1)
        self.assertEqual(self.run_cli(*command, stdin=bad_header, code=1,
                                      error="invalid delimited header: invalid quoting or embedded line break"), [])
        self.assertEqual(self.fixture.requests, [])
        reports = self.run_cli(*command, stdin=payload, code=2)
        self.assertEqual(
            [row["status"] for row in reports],
            ["submitted", "invalid_record", "rejected", "invalid_record", "submitted"],
        )
        self.assertEqual(reports[2]["http_status"], 409)
        self.assertEqual(reports[0]["idempotency_key"], reports[2]["idempotency_key"])
        self.assertIn("due", reports[3]["error"])
        self.assertEqual(len(self.fixture.jobs), 2)
        self.assert_typed_file_record(reports[0])

    def test_xml_keeps_typed_unicode_and_rejects_duplicate_or_nested_fields(self):
        root = ET.Element("records")
        for index, carton in enumerate((
            TYPED_CARTON,
            {**TYPED_CARTON, "carton_id": "CARTON-0043"},
            {**TYPED_CARTON, "carton_id": "CARTON-0044"},
            {**TYPED_CARTON, "carton_id": "CARTON-0045"},
            {**TYPED_CARTON, "carton_id": "CARTON-0046"},
        )):
            record = ET.SubElement(root, "record")
            for name, value in carton.items():
                ET.SubElement(record, name).text = value
            if index == 1:
                ET.SubElement(record, "item_id").text = "different-item"
            elif index == 2:
                ET.SubElement(ET.SubElement(record, "unmapped"), "nested").text = "data"
            elif index == 3:
                record.text = "\u00a0"
            else:
                record.text = "\n\t  "
        command = ("submit-xml", "--mapping", LOOKUP_MAPPING, "-")
        xml = ET.tostring(root, encoding="unicode")
        reports = self.run_cli(*command, stdin=xml, code=2)
        self.assertEqual(
            [row["status"] for row in reports],
            ["submitted", "invalid_record", "invalid_record", "invalid_record", "submitted"],
        )
        self.assertIn("duplicate", reports[1]["error"])
        self.assertIn("text only", reports[2]["error"])
        self.assertIn("expected unqualified XML fields", reports[3]["error"])
        self.assert_typed_file_record(reports[0])
        replay = self.run_cli(*command, stdin=xml, code=2)
        self.assertEqual(reports[0]["job_id"], replay[0]["job_id"])
        self.assertTrue(replay[0]["replayed"])
        requests = len(self.fixture.requests)
        self.assertEqual(self.run_cli(*command, stdin="<!DOCTYPE records>" + xml, code=1), [])
        self.assertEqual(self.run_cli(*command, stdin=xml[:-5], code=1), [])
        self.assertEqual(len(self.fixture.requests), requests)
        self.assertEqual(len(self.fixture.jobs), 2)

    def test_soap_retains_document_literal_export_and_replays_without_post(self):
        namespaces = {
            "1.1": "http://schemas.xmlsoap.org/soap/envelope/",
            "1.2": "http://www.w3.org/2003/05/soap-envelope",
        }
        source_schema = "urn:synthetic:cartons"
        self.env["VELLUM_SOURCE_TOKEN"] = SOURCE_TOKEN
        source = self.env["VELLUM_URL"] + "/synthetic-soap-export"
        records = ET.Element("records")
        for item in (TYPED_CARTON, {**TYPED_CARTON, "carton_id": "CARTON-43", "due": ""}):
            record = ET.SubElement(records, "record")
            for key, value in item.items():
                ET.SubElement(record, key).text = value

        def envelope(version, operation, records=None):
            ns = namespaces[version]
            root = ET.Element(f"{{{ns}}}Envelope")
            body = ET.SubElement(root, f"{{{ns}}}Body")
            node = ET.SubElement(body, operation)
            if records is not None:
                node.append(records)
            return ET.tostring(root, encoding="utf-8")

        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            request = directory / "request.xml"
            base = ("--mapping", LOOKUP_MAPPING, "--response-namespace", source_schema,
                    "--response-element", "ExportResponse")
            action = "urn:synthetic:export"
            for version in namespaces:
                with self.subTest(version=version):
                    options = (*base, "--soap-version", version)
                    snapshot = directory / f"soap-{version}.xml"
                    self.fixture.expected_snapshot = snapshot
                    request.write_bytes(envelope(version, f"{{{source_schema}}}Export"))
                    response = envelope(version, f"{{{source_schema}}}ExportResponse", records)
                    self.fixture.soap_response = response
                    command = ("submit-soap", *options, "--action", action, "--request", request,
                               "--snapshot", snapshot, source)
                    self.fixture.feed_mode = "truncated"
                    requests = len(self.fixture.requests)
                    self.assertEqual(self.run_cli(*command, code=1), [])
                    self.assertFalse(snapshot.exists())
                    self.assertEqual(len(self.fixture.requests), requests)
                    self.fixture.feed_mode = "complete"
                    first = self.run_cli(*command, code=2)
                    self.assertEqual(self.fixture.snapshots_at_submission[-1], response)
                    self.assertEqual([row["status"] for row in first], ["submitted", "invalid_record"])
                    self.assert_typed_file_record(first[0])
                    token, content_type, soap_action, received = self.fixture.soap_requests[-1]
                    self.assertEqual(token, f"Bearer {SOURCE_TOKEN}")
                    self.assertEqual(received, request.read_bytes())
                    if version == "1.1":
                        self.assertEqual(content_type, "text/xml; charset=utf-8")
                        self.assertEqual(soap_action, f'"{action}"')
                    else:
                        self.assertEqual(content_type, f'application/soap+xml; charset=utf-8; action="{action}"')
                        self.assertIsNone(soap_action)
                    posts = len(self.fixture.soap_requests)
                    replay = self.run_cli("submit-soap-snapshot", *options, snapshot, code=2)
                    self.assertEqual(replay[0]["job_id"], first[0]["job_id"])
                    self.assertTrue(replay[0]["replayed"])
                    self.assertEqual(len(self.fixture.soap_requests), posts)
                    self.assertEqual(self.run_cli(*command, code=1), [])
                    self.assertEqual(len(self.fixture.soap_requests), posts)

            requests = len(self.fixture.requests)
            for response in (
                envelope("1.2", f"{{{namespaces['1.2']}}}Fault"),
                envelope("1.2", "{urn:wrong}ExportResponse", records),
                envelope("1.1", f"{{{source_schema}}}ExportResponse", records),
                envelope("1.2", f"{{{source_schema}}}ExportResponse", records)[:-10],
            ):
                snapshot = directory / "invalid.xml"
                snapshot.write_bytes(response)
                self.assertEqual(self.run_cli("submit-soap-snapshot", *base, snapshot, code=1), [])
                self.assertEqual(len(self.fixture.requests), requests)
            self.assertEqual(len(self.fixture.jobs), 1)

    def test_production_manifest_submits_once_and_reads_ordered_instance_receipts(self):
        data = json.loads((ROOT / "examples" / "carton-data.json").read_text())
        mapping = json.loads(MAPPING.read_text())
        manifest = {
            "source_id": mapping["source_id"], "tenant_id": TENANT, "batch_id": "J01",
            "job": {
                **{field: mapping[field] for field in ("revision_id", "site_id", "printer_id")},
                "production": {
                    "counter_id": "50000000-0000-4000-8000-000000000001",
                    "publication": {
                        "label_id": "60000000-0000-4000-8000-000000000001",
                        "package_sha256": "a" * 64, "revision_number": 3, "activation": 5,
                    },
                    "copies_per_serial": 2,
                    "queue_sequence": 1,
                    "records": [
                        {"record_id": "J01-0001", "data": data},
                        {"record_id": "J01-0002", "serial_count": 2, "data": data},
                    ],
                },
            },
        }
        command = ("submit-production", "-")
        self.fixture.drop_first_receipt = True
        first, = self.run_cli(*command, stdin=json.dumps(manifest), code=0)
        replay, = self.run_cli(*command, stdin=json.dumps(manifest), code=0)
        self.assertTrue(first["replayed"])
        self.assertTrue(replay["replayed"])
        self.assertEqual(first["job_id"], replay["job_id"])
        self.assertEqual(len(self.fixture.jobs), 1)
        self.assertEqual(len(self.fixture.requests), 3)
        key, request = self.fixture.requests[0]
        batch_namespace = uuid.uuid5(uuid.UUID(mapping["source_id"]), "vellum/production-batch")
        self.assertEqual(key, uuid.uuid5(batch_namespace, "J01"))
        self.assertEqual(json.loads(request), manifest["job"])
        self.assertTrue(all(attempt == (key, request) for attempt in self.fixture.requests))

        # These are supplied contract receipts, not allocations made by the CLI.
        receipts = [
            {"instance_id": str(uuid.uuid4()), "record_id": record_id,
             "serial": serial, "copy_number": copy_number}
            for record_id, serial in [
                ("J01-0001", "0043"), ("J01-0002", "0044"), ("J01-0002", "0045"),
            ]
            for copy_number in (1, 2)
        ]
        self.fixture.instance_receipts[first["job_id"]] = receipts
        instances = self.run_cli("instances", "--tenant", TENANT, first["job_id"], code=0)
        self.assertEqual(instances, receipts)

        invalid = copy.deepcopy(manifest)
        records = invalid["job"]["production"]["records"]
        records[1]["record_id"] = records[0]["record_id"]
        self.assertEqual(self.run_cli(*command, stdin=json.dumps(invalid), code=1), [])
        records[1]["record_id"] = "J01-0002"
        records[1]["serial_count"] = 1000
        self.assertEqual(self.run_cli(*command, stdin=json.dumps(invalid), code=1), [])
        self.assertEqual(len(self.fixture.requests), 3)

        f07_template = {**manifest, "source_id": "33000000-0000-4000-8000-000000000001"}
        f07_jobs = list(f07_manifests(f07_template, ["capture-a", "capture-b"], data))
        self.assertEqual([job["job"]["production"]["queue_sequence"] for job in f07_jobs],
                         list(range(1, 11)) * 2)
        self.assertEqual({job["job"]["printer_id"] for job in f07_jobs}, {"capture-a", "capture-b"})
        f07_records = []
        requested_instances = 0
        for item in f07_jobs:
            production = item["job"]["production"]
            records = production["records"]
            f07_records.extend(records)
            requested_instances += sum(
                record["serial_count"] * production["copies_per_serial"] for record in records
            )
            self.run_cli(*command, stdin=json.dumps(item), code=0)
        self.assertEqual(len(f07_jobs), 20)
        self.assertEqual(len({row["record_id"] for row in f07_records}), 10_000)
        self.assertEqual(sum(row["serial_count"] for row in f07_records), 15_000)
        self.assertEqual(requested_instances, 30_000)
        self.assertEqual(len(self.fixture.jobs), 21)

        changed = copy.deepcopy(manifest)
        changed["job"]["production"]["records"].reverse()
        self.assertEqual(self.run_cli(*command, stdin=json.dumps(changed), code=1, error="HTTP 409"), [])
        self.assertEqual(self.fixture.requests[-1][0], key)
        self.assertEqual(len(self.fixture.jobs), 21)
        self.assertEqual(self.fixture.jobs[key][1], first["job_id"])

        defaults = copy.deepcopy(manifest)
        defaults["batch_id"] = "defaults"
        job = defaults["job"]
        production = job["production"]
        del production["copies_per_serial"]
        record = production["records"][0]
        production["records"] = [record]
        record["record_id"] = "箱" * 200
        record["data"] = {"item": {"type": "text", "value": "x"}}
        job["printer_id"] = "a._-" * 16
        self.run_cli(*command, stdin=json.dumps(defaults), code=0)
        raw = self.fixture.requests[-1][1]
        self.assertEqual(json.loads(raw), job)
        before = len(self.fixture.requests)
        for target, field, values in [
            (production, "copies_per_serial", [None, 0]),
            (record, "serial_count", [None, 0]),
            (record, "record_id", ["   ", "A\nB", "箱" * 201]),
            (job, "printer_id", ["", "bad name", "é", "p" * 65]),
        ]:
            saved = target.copy()
            for value in values:
                with self.subTest(field=field, value=value):
                    target[field] = value
                    self.assertEqual(self.run_cli(*command, stdin=json.dumps(defaults), code=1), [])
            target.clear()
            target.update(saved)

        # Size the actual wire body from the observed one-byte value. The compact
        # input and the service request have different envelopes and whitespace.
        defaults["batch_id"] = "boundary"
        item = record["data"]["item"]
        item["value"] = "x" * (2 * 1024 * 1024 - len(raw) + 2)
        self.assertEqual(self.run_cli(*command, stdin=json.dumps(defaults), code=1,
                                      error="exceeds 2 MiB"), [])
        self.assertEqual(len(self.fixture.requests), before)
        item["value"] = item["value"][:-1]
        self.run_cli(*command, stdin=json.dumps(defaults), code=0)
        self.assertEqual(len(self.fixture.requests[-1][1]), 2 * 1024 * 1024)

        # A typed production record can supply an external table. Validation
        # happens before submission, even when a previous request used the key.
        defaults["batch_id"] = "table"
        row = {"code": {"type": "text", "value": "000042"}}
        table = {"key": "code", "columns": {"code": "text"}, "rows": [row]}
        record["data"] = {"parts": {"type": "lookup_table", "value": table}}
        self.run_cli(*command, stdin=json.dumps(defaults), code=0)
        self.assertEqual(json.loads(self.fixture.requests[-1][1]), job)
        before = len(self.fixture.requests)
        table["rows"].append(row)
        self.assertEqual(self.run_cli(*command, stdin=json.dumps(defaults), code=1,
                                      error="invalid typed binding"), [])
        self.assertEqual(len(self.fixture.requests), before)

    def test_xlsx_imports_typed_cells_and_isolates_bad_records(self):
        typed = {
            **TYPED_CARTON, "due": date(2026, 2, 3), "active": True,
            "units": 2, "total_grams": 250, "copies": 1,
        }
        records = [list(row.values()) for row in (
            typed,
            {**typed, "carton_id": "CARTON-0043", "item_id": 42},
            {**typed, "carton_id": "CARTON-0044", "units": ("1+1", 2)},
            {**typed, "lot": "changed-lot"},
            {**typed, "carton_id": "CARTON-0046", "due": None},
            {**typed, "carton_id": "CARTON-0045"},
        )]
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "cartons.xlsx"
            write_carton_workbook(path, records)
            command = ("submit-xlsx", "--mapping", LOOKUP_MAPPING, "--sheet", "Cartons", path)
            results = self.run_cli(*command, code=2)
            self.assertEqual(
                [row["status"] for row in results],
                ["submitted", "invalid_record", "invalid_record", "rejected",
                 "invalid_record", "submitted"],
            )
            self.assertIn("item_id", results[1]["error"])
            self.assertIn("literal", results[2]["error"])
            self.assertEqual(results[3]["http_status"], 409)
            self.assertIn("due", results[4]["error"])
            self.assert_typed_file_record(results[0])
            replay = self.run_cli(*command, code=2)
            self.assertEqual(results[0]["job_id"], replay[0]["job_id"])
            self.assertTrue(replay[0]["replayed"])
            requests = len(self.fixture.requests)
            write_carton_workbook(path, records, shared_count=10**12)
            self.assertEqual(self.run_cli(*command, code=1), [])
            self.assertEqual(len(self.fixture.requests), requests)
        self.assertEqual(len(self.fixture.jobs), 2)

    def test_xlsx_physical_rows_and_native_identity_types_are_validated(self):
        first = {**TYPED_CARTON, "due": date(2026, 2, 3)}
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "cartons.xlsx"
            command = ("submit-xlsx", "--mapping", LOOKUP_MAPPING, "--sheet", "Cartons", path)
            for variant in (
                {"shared_count": 500_001, "shared_path": "xl\\sharedStrings.xml"},
                {"shared_count": 500_001, "shared_path": "XL/SHAREDSTRINGS.XML"},
                {"split_row": True},
                {"crossed_coordinate": True},
                {"duplicate_coordinate": True},
            ):
                with self.subTest(variant=variant):
                    write_carton_workbook(path, [list(first.values())], **variant)
                    self.assertEqual(self.run_cli(*command, code=1), [])
                    self.assertEqual(self.fixture.requests, [])

            records = [
                {**first, "carton_id": date(2026, 2, 3)},
                {**first, "carton_id": "CARTON-0043", "item_id": date(2026, 2, 3)},
                first,
                {**TYPED_CARTON, "carton_id": "CARTON-0044"},
            ]
            write_carton_workbook(path, [list(row.values()) for row in records])
            results = self.run_cli(*command, code=2)
            self.assertEqual([row["status"] for row in results],
                             ["invalid_record", "invalid_record", "submitted", "submitted"])
            self.assertIsNone(results[0]["idempotency_key"])
            self.assertIn("item_id", results[1]["error"])
            for report in results[2:]:
                self.assert_typed_file_record(report)
            self.assertEqual(len(self.fixture.requests), 2)

    def test_json_document_preflights_syntax_and_reports_bad_items_in_order(self):
        record = {
            **TYPED_CARTON, "active": True, "units": 2, "total_grams": 250,
            "copies": 1, "extra_decimal": 1.25, "extra_integer": -(2**63),
        }
        valid = json.dumps(record, ensure_ascii=False, indent=2)
        command = ("submit-json", "--mapping", LOOKUP_MAPPING, "-")
        malformed = (
            valid, f"[{valid},", f"[{valid}, {{\"item\": tru}}]",
            f"[{valid},]", f"[{valid}] []", f"[{valid}]" + " " * (16 * 1024**2),
            f"[{valid}," + "0," * 99_999 + "0]",
        )
        for index, document in enumerate(malformed):
            with self.subTest(malformed=index):
                self.assertEqual(self.run_cli(*command, stdin=document, code=1), [])
                self.assertEqual(self.fixture.requests, [])

        entries = [
            valid,
            "false",
            valid[:-1] + ',"item_id":"duplicate"}',
            json.dumps({name: value for name, value in record.items() if name != "due"}),
            valid[:-1] + f',"overflow":{2**63}}}',
            valid[:-1] + ',"overflow":1e400}',
            json.dumps({**record, "title": "a" * (64 * 1024)}),
            json.dumps({**record, "lot": "different-lot"}),
            json.dumps({**record, "carton_id": "CARTON-0041"}, ensure_ascii=False),
        ]
        document = "[\n" + ",\n".join(entries) + "\n]"
        reports = self.run_cli(*command, stdin=document, code=2)
        self.assertEqual([row["row"] for row in reports], list(range(1, 10)))
        self.assertEqual(
            [row["status"] for row in reports],
            ["submitted", *(["invalid_record"] * 6), "rejected", "submitted"],
        )
        self.assertIn("due", reports[3]["error"])
        self.assertIn("64 KiB", reports[6]["error"])
        self.assertEqual(reports[7]["http_status"], 409)
        self.assertEqual(reports[7]["idempotency_key"], reports[0]["idempotency_key"])
        self.assertEqual([reports[0]["item_id"], reports[-1]["item_id"]],
                         ["CARTON-0042", "CARTON-0041"])
        self.assert_typed_file_record(reports[0])
        self.assertEqual(len(self.fixture.jobs), 2)

    def test_f04_file_formats_replay_the_same_ordered_typed_records(self):
        records = [
            TYPED_CARTON,
            {**TYPED_CARTON, "carton_id": "CARTON-0043", "due": ""},
            {**TYPED_CARTON, "carton_id": "CARTON-0041"},
        ]
        root = ET.Element("records")
        for row in records:
            element = ET.SubElement(root, "record")
            for key, value in row.items():
                if value:
                    ET.SubElement(element, key).text = value
        json_records = [
            {**row, "active": True, "units": 2, "total_grams": 250, "copies": 1}
            for row in records
        ]
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            inputs = {}
            for extension, delimiter in (("csv", ","), ("tsv", "\t")):
                path = directory / f"cartons.{extension}"
                with path.open("w", encoding="utf-8", newline="") as output:
                    writer = csv.DictWriter(output, fieldnames=TYPED_CARTON, delimiter=delimiter)
                    writer.writeheader()
                    writer.writerows(records)
                inputs[extension] = (path,)
            xml = directory / "cartons.xml"
            xml.write_bytes(ET.tostring(root, encoding="utf-8"))
            inputs["xml"] = (xml,)
            document = directory / "cartons.json"
            document.write_text(json.dumps(json_records, ensure_ascii=False, indent=2), encoding="utf-8")
            inputs["json"] = (document,)
            workbook = directory / "cartons.xlsx"
            write_carton_workbook(workbook, [
                list({**row, "due": date.fromisoformat(row["due"]) if row["due"] else None}.values())
                for row in json_records
            ])
            inputs["xlsx"] = ("--sheet", "Cartons", workbook)

            baseline = None
            for kind, args in inputs.items():
                with self.subTest(format=kind):
                    reports = self.run_cli(f"submit-{kind}", "--mapping", LOOKUP_MAPPING, *args, code=2)
                    self.assertEqual([row["status"] for row in reports],
                                     ["submitted", "invalid_record", "submitted"])
                    self.assertIn("due", reports[1]["error"])
                    self.assert_typed_file_record(reports[0])
                    keys = [(reports[i]["item_id"], reports[i]["idempotency_key"], reports[i]["job_id"])
                            for i in (0, 2)]
                    self.assertEqual([key[0] for key in keys], ["CARTON-0042", "CARTON-0041"])
                    self.assertEqual([reports[i]["replayed"] for i in (0, 2)],
                                     [baseline is not None] * 2)
                    if baseline is None:
                        baseline = keys
                    self.assertEqual(keys, baseline)
        self.assertEqual(len(self.fixture.requests), 10)
        self.assertEqual(len(self.fixture.jobs), 2)


class ServiceContract(CliTest):
    def test_wms_fixture_on_real_service(self):
        api = os.environ["VELLUM_FIXTURE_API_URL"]
        url = urllib.parse.urlsplit(api)
        self.assertEqual(url.scheme, "http")
        self.assertIn(url.hostname, ("127.0.0.1", "::1"))
        self.assertEqual(os.environ["VELLUM_FIXTURE_PRINTER_ID"], "carton-capture")
        self.env = {
            **os.environ,
            "VELLUM_URL": api,
            "VELLUM_TOKEN": os.environ["VELLUM_FIXTURE_OPERATOR_TOKEN"],
        }
        mapping = json.loads(MAPPING.read_text())
        mapping.update(
            revision_id=json.loads(os.environ["VELLUM_FIXTURE_PUBLICATION"])["revision_id"],
            tenant_id=os.environ["VELLUM_FIXTURE_TENANT_ID"],
            site_id=os.environ["VELLUM_FIXTURE_SITE_ID"],
            printer_id=os.environ["VELLUM_FIXTURE_PRINTER_ID"],
        )
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "wms-cartons.mapping.json"
            path.write_text(json.dumps(mapping))
            first = self.submit(mapping=path)
            second = self.submit(mapping=path)
        self.assertEqual(
            [row["status"] for row in first],
            ["submitted", "invalid_record", "submitted", "invalid_record"],
        )
        self.assertEqual(first[0]["item_id"], "000042")
        for index in (0, 2):
            self.assertFalse(first[index]["replayed"])
            self.assertTrue(second[index]["replayed"])
            self.assertEqual(first[index]["job_id"], second[index]["job_id"])
        self.assertNotEqual(first[0]["job_id"], first[2]["job_id"])
        status, = self.run_cli("status", "--tenant", mapping["tenant_id"], first[0]["job_id"], code=0)
        self.assertEqual(status["revision_id"], mapping["revision_id"])
        self.assertEqual(status["content_length"], 544)
        self.assertEqual(status["content_sha256"], CARTON_SHA256)


if __name__ == "__main__":
    if "VELLUM_FIXTURE_PUBLICATION" in os.environ:
        BINARY = Path(os.environ["VELLUM_INTEGRATIONS_BIN"]).resolve()
        target = "ServiceContract"
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("binary", type=Path)
        args = parser.parse_args()
        BINARY = args.binary.resolve()
        target = "Contract"
    unittest.main(argv=[__file__], defaultTest=target, verbosity=2)

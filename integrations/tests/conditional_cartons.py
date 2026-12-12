#!/usr/bin/env python3
"""Drive the carton producer, workflow CLI and SDK against a loopback jobs fixture."""

import argparse
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
import uuid

import wms_contract as wms


class CartonHandler(wms.JobsHandler):
    def do_POST(self):
        if self.headers["Idempotency-Key"] == self.server.deferred:
            self.server.defer_first = True
        super().do_POST()

    def reply(self, status, value, headers=None):
        # The service has already stored the job, but the caller cannot see its receipt.
        if status in (200, 201) and self.headers["Idempotency-Key"] == self.server.masked:
            return super().reply(503, {}, {"Retry-After": "0"})
        return super().reply(status, value, headers)


def carton(number, units):
    return {
        **wms.TYPED_CARTON, "carton_id": f"CARTON-{number:04}", "active": True,
        "units": units, "total_grams": 125 * units if type(units) is int else 0, "copies": 1,
    }


class ConditionalCartons(wms.CliTest):
    setUp = wms.Contract.setUp
    cleanup_fixture = wms.Contract.cleanup_fixture

    def test_conditional_routes_exhaustion_and_same_key_recovery(self):
        self.fixture.RequestHandlerClass = CartonHandler
        mapping = json.loads(wms.LOOKUP_MAPPING.read_text())
        source = uuid.UUID(mapping["source_id"])
        records = [
            carton(42, 2), carton(43, 1), carton(43, 2), carton(44, 0),
            carton(45, 1), carton(46, True), carton(47, "2"), carton(48, 11), carton(49, 10),
        ]
        keys = [uuid.uuid5(source, record["carton_id"]) for record in records]
        self.fixture.masked = str(keys[0])
        self.fixture.deferred = str(keys[4])
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            multi = directory / "multi.json"
            multi.write_text(json.dumps({**mapping, "printer_id": "multi-capture"}))
            cartons = directory / "cartons.json"
            cartons.write_text(json.dumps(records))
            plan = directory / "workflow.json"
            producer = wms.ROOT / "integrations/examples/route_cartons.py"
            plan.write_bytes(subprocess.check_output(
                [sys.executable, producer, wms.LOOKUP_MAPPING, multi, cartons], timeout=10))
            snapshot = directory / "approved.json"
            proof = self.run_cli("prepare-workflow", "--snapshot", snapshot, plan, code=2)
            self.assertEqual(self.fixture.requests, [])
            self.assertEqual(proof[0]["data"]["item_id"], {"type": "text", "value": "000042"})
            self.assertEqual(proof[0]["data"]["weight_grams"], {"type": "integer", "value": 250})
            self.assertEqual(proof[0]["data"]["due"]["value"], "2026-02-03")
            retained = snapshot.read_bytes()
            path = directory / "outcomes.jsonl"
            reports = self.run_cli("submit-workflow", "--retained", "--reports", path, snapshot, code=2)
            original = path.read_bytes()
            self.assertEqual([json.loads(line) for line in original.splitlines()], reports)
            self.assertEqual([row["row"] for row in reports], list(range(1, len(records) + 1)))
            self.assertEqual([row["route"] for row in reports], [
                "multi", "single", "multi", "invalid_units", "single",
                "invalid_units", "invalid_units", "invalid_units", "multi",
            ])
            self.assertEqual([row["status"] for row in reports], [
                "unconfirmed", "submitted", "rejected", "invalid_record", "unconfirmed",
                "invalid_record", "invalid_record", "invalid_record", "submitted",
            ])
            for index, row in enumerate(reports):
                if row["status"] == "invalid_record":
                    self.assertTrue(row["error"])
                    self.assertIsNone(row["idempotency_key"])
                    continue
                self.assertEqual(row["item_id"], records[index]["carton_id"])
                self.assertEqual(row["idempotency_key"], str(keys[index]))
                self.assertEqual(row["destination"], proof[index]["destination"])
                if row["status"] == "submitted":
                    self.assertEqual(row["job_id"], self.fixture.jobs[keys[index]][1])
            self.assertEqual(reports[0]["http_status"], 503)
            self.assertTrue(reports[0]["error"])
            self.assertEqual(reports[2]["http_status"], 409)
            self.assertEqual(reports[4]["http_status"], 429)
            self.assertEqual(reports[4]["retry_after_seconds"], 120)
            requests = self.fixture.requests
            self.assertEqual([key for key, _ in requests], [keys[i] for i in (0, 0, 0, 1, 2, 4, 8)])
            self.assertEqual(requests[:3], [requests[0]] * 3)
            self.assertEqual([json.loads(body)["printer_id"] for _, body in requests[2:]], [
                "multi-capture", "carton-capture", "multi-capture", "carton-capture", "multi-capture",
            ])
            self.assertEqual(set(self.fixture.jobs), {keys[0], keys[1], keys[8]})
            jobs = self.fixture.jobs.copy()

            # Only the exhausted row is due. Keep the deferred row pending and the 409 terminal.
            self.fixture.masked = None
            retry = json.loads(retained)
            retry["items"] = [
                retry["items"][row["row"] - 1] for row in reports
                if row["status"] == "unconfirmed" and not row.get("retry_after_seconds")
            ]
            request = directory / "retry.json"
            request.write_text(json.dumps(retry))
            receipts = directory / "recovered.jsonl"
            output = subprocess.check_output([SDK, request, receipts], env=self.env, timeout=12)
            self.assertEqual(receipts.read_bytes(), output)
            recovered, = [json.loads(line) for line in output.splitlines()]
            self.assertEqual(recovered["status"], "submitted")
            self.assertTrue(recovered["replayed"])
            self.assertEqual(recovered["job_id"], jobs[keys[0]][1])
            self.assertEqual(recovered["idempotency_key"], reports[0]["idempotency_key"])
            self.assertEqual(requests[7:], [requests[0]])
            self.assertEqual(self.fixture.jobs, jobs)
            self.assertEqual(snapshot.read_bytes(), retained)
            self.assertEqual(path.read_bytes(), original)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("client", type=Path)
    parser.add_argument("sdk", type=Path)
    args = parser.parse_args()
    wms.BINARY = args.client.resolve()
    SDK = args.sdk.resolve()
    unittest.main(argv=[__file__], verbosity=2)

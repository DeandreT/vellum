#!/usr/bin/env python3
"""Exercise workflow entry points locally, or as a hook in the owned carton fixture."""

import argparse
import csv
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
import urllib.parse
import urllib.request
import uuid

import wms_contract as wms


def workflow_routes(mapping):
    return {
        "routes": [
            {"name": "carton", "mapping": mapping},
            {"name": "peer", "mapping": {**mapping, "site_id": "20000000-0000-4000-8000-000000000099"}},
        ],
    }


def carton_rows():
    with wms.BATCH.open(newline="", encoding="utf-8") as file:
        return list(csv.DictReader(file))


def as_item(route, record):
    return {"route": route, "record": record}


def write_manifest(path, manifest):
    path.write_text(json.dumps(manifest, ensure_ascii=False), encoding="utf-8")


class WorkflowContract(wms.CliTest):
    setUp = wms.Contract.setUp
    cleanup_fixture = wms.Contract.cleanup_fixture

    def test_ordered_routes_exact_proof_and_callback_replay(self):
        valid, invalid, second, _ = carton_rows()
        valid["unit_count"] = 24
        manifest = {
            **workflow_routes(json.loads(wms.MAPPING.read_text())),
            "items": [
                as_item("carton", valid),
                as_item("absent", second),
                as_item("peer", second),
                as_item("carton", second),
                as_item("carton", invalid),
            ],
        }
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            source = directory / "workflow.json"
            snapshot = directory / "retained.json"
            receipts = directory / "outcomes.jsonl"
            write_manifest(source, manifest)
            approved_bytes = source.read_bytes()
            service_env = self.env.copy()
            del self.env["VELLUM_URL"]
            del self.env["VELLUM_TOKEN"]
            proof = self.run_cli("prepare-workflow", "--snapshot", snapshot, source, code=2)
            self.assertEqual([row["status"] for row in proof],
                             ["prepared", "invalid_record", "prepared", "prepared", "invalid_record"])
            self.assertEqual(self.fixture.requests, [])
            self.assertEqual(proof[0]["data"], json.loads((wms.ROOT / "examples/carton-data.json").read_text()))
            manifest["items"][0] = as_item("peer", {**valid, "ship_to": "Changed producer destination"})
            write_manifest(source, manifest)
            changed = self.run_cli("prepare-workflow", "--snapshot", directory / "changed.json",
                                   source, code=2)[0]
            self.assertEqual(changed["idempotency_key"], proof[0]["idempotency_key"])
            self.assertNotEqual(changed["data"], proof[0]["data"])
            self.assertNotEqual(changed["destination"], proof[0]["destination"])
            self.assertEqual(snapshot.read_bytes(), approved_bytes)
            self.env = service_env

            self.fixture.drop_first_receipt = True
            first = self.run_cli("submit-workflow", "--retained", "--reports", receipts, snapshot, code=2)
            self.assertEqual([row["row"] for row in first], [1, 2, 3, 4, 5])
            self.assertEqual([row["status"] for row in first],
                             ["submitted", "invalid_record", "submitted", "rejected", "invalid_record"])
            self.assertEqual(first[3]["http_status"], 409)
            self.assertEqual(first[2]["idempotency_key"], first[3]["idempotency_key"])
            self.assertEqual(first[0]["idempotency_key"], proof[0]["idempotency_key"])
            self.assertEqual(first[0]["destination"], proof[0]["destination"])
            self.assertEqual(first[2]["destination"], proof[2]["destination"])
            self.assertTrue(first[0]["replayed"])
            self.assertEqual(self.fixture.requests[0], self.fixture.requests[1])
            self.assertEqual(json.loads(self.fixture.requests[0][1]),
                             {**proof[0]["destination"], "data": proof[0]["data"]})
            if renderer := os.environ.get("VELLUM_WORKFLOW_VELLUM_BIN"):
                render_carton(directory, renderer, proof[0]["data"])
            self.assertEqual([json.loads(line) for line in receipts.read_text().splitlines()], first)
            self.assertEqual(snapshot.read_bytes(), approved_bytes)
            requests = len(self.fixture.requests)
            self.assertEqual(self.run_cli("submit-workflow", "--retained", "--reports", receipts,
                                          snapshot, code=1), [])
            self.assertEqual(len(self.fixture.requests), requests)

            source.write_text("replaced producer input")
            replay = self.run_cli("submit-workflow", "--retained", "--reports", directory / "replay.jsonl",
                                  snapshot, code=2)
            for index in (0, 2):
                self.assertTrue(replay[index]["replayed"])
                self.assertEqual(replay[index]["job_id"], first[index]["job_id"])
            if sdk_bin := os.environ.get("VELLUM_WORKFLOW_SDK_BIN"):
                sdk_file = directory / "sdk-replay.jsonl"
                sdk = subprocess.run([sdk_bin, snapshot, sdk_file], env=self.env, capture_output=True,
                                     text=True, timeout=20)
                self.assertEqual(sdk.returncode, 2, sdk.stderr)
                self.assertEqual(sdk_file.read_text(), sdk.stdout)
                self.assertEqual([json.loads(line) for line in sdk.stdout.splitlines()], replay)
            self.assertEqual(len(self.fixture.jobs), 2)

    def test_workflow_cannot_coerce_scalar_or_nested_input_to_a_table(self):
        mapping = json.loads(wms.MAPPING.read_text())
        mapping["fields"]["destination"]["kind"] = "lookup_table"
        first, _, second, _ = carton_rows()
        second["ship_to"] = {"type": "lookup_table", "value": {
            "key": "code", "columns": {"code": "text"}, "rows": [],
        }}
        manifest = {
            **workflow_routes(mapping),
            "items": [as_item("carton", first), as_item("carton", second)],
        }
        with tempfile.TemporaryDirectory() as temporary:
            source = Path(temporary) / "workflow.json"
            reports = Path(temporary) / "outcomes.jsonl"
            write_manifest(source, manifest)
            proof = self.run_cli("prepare-workflow", "--retained", source, code=2)
            outcomes = self.run_cli("submit-workflow", "--retained", "--reports", reports,
                                    source, code=2)
            for rows in (proof, outcomes):
                self.assertEqual([row["status"] for row in rows], ["invalid_record"] * 2)
            self.assertEqual(self.fixture.requests, [])

    def test_malformed_or_cross_tenant_plan_starts_no_admission(self):
        manifest = {
            **workflow_routes(json.loads(wms.MAPPING.read_text())),
            "items": [as_item("carton", carton_rows()[0])],
        }
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            source = directory / "workflow.json"
            receipts = directory / "outcomes.jsonl"
            command = ("submit-workflow", "--retained", "--reports", receipts, source)
            write_manifest(source, manifest)
            self.assertEqual(self.run_cli("submit-workflow", "--reports", receipts, source, code=2), [])
            source.write_text(json.dumps(manifest)[:-1])
            self.assertEqual(self.run_cli(*command, code=1), [])
            self.assertFalse(receipts.exists())
            manifest["routes"][1]["mapping"]["tenant_id"] = str(uuid.uuid4())
            write_manifest(source, manifest)
            self.assertEqual(self.run_cli(*command, code=1), [])
            self.assertFalse(receipts.exists())
            self.assertEqual(self.fixture.requests, [])

    def test_lost_stdout_callback_leaves_the_durable_outcomes(self):
        manifest = {
            **workflow_routes(json.loads(wms.MAPPING.read_text())),
            "items": [as_item("carton", row) for row in carton_rows()[:3]],
        }
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            source = directory / "workflow.json"
            snapshot = directory / "retained.json"
            receipts = directory / "outcomes.jsonl"
            write_manifest(source, manifest)
            command = (wms.BINARY, "submit-workflow", "--snapshot", snapshot,
                       "--reports", receipts, source)
            self.disconnect_stdout(command)
            outcomes = [json.loads(line) for line in receipts.read_text().splitlines()]
            self.assertEqual([row["status"] for row in outcomes],
                             ["submitted", "invalid_record", "submitted"])
            self.assertEqual(len(self.fixture.jobs), 2)
            if sdk_bin := os.environ.get("VELLUM_WORKFLOW_SDK_BIN"):
                sdk_manifest = {
                    **workflow_routes({**json.loads(wms.MAPPING.read_text()), "source_id": str(uuid.uuid4())}),
                    "items": manifest["items"],
                }
                sdk_source = directory / "sdk-workflow.json"
                sdk_snapshot = directory / "sdk-retained.json"
                sdk_receipts = directory / "sdk-outcomes.jsonl"
                write_manifest(sdk_source, sdk_manifest)
                self.run_cli("prepare-workflow", "--snapshot", sdk_snapshot, sdk_source, code=2)
                self.disconnect_stdout((sdk_bin, sdk_snapshot, sdk_receipts))
                sdk_outcomes = [json.loads(line) for line in sdk_receipts.read_text().splitlines()]
                self.assertEqual([row["row"] for row in sdk_outcomes], [1, 2, 3])
                self.assertEqual([row["status"] for row in sdk_outcomes],
                                 ["submitted", "invalid_record", "submitted"])
                for index in (0, 2):
                    self.assertFalse(sdk_outcomes[index]["replayed"])
                    self.assertNotEqual(sdk_outcomes[index]["job_id"], outcomes[index]["job_id"])
                self.assertEqual(len(self.fixture.jobs), 4)

    def disconnect_stdout(self, command):
        with subprocess.Popen(command, env=self.env, stdout=subprocess.PIPE,
                              stderr=subprocess.DEVNULL) as process:
            process.stdout.close()
            self.assertEqual(process.wait(timeout=20), 1)


def run_headless(binary, args):
    result = subprocess.run([binary, *args], check=True, capture_output=True, timeout=20)
    return json.loads(result.stdout)


def render_carton(directory, renderer, record, package_sha=None):
    package = directory / "approved.vpack"
    data = directory / "prepared-data.json"
    export = directory / "proof.zpl"
    write_manifest(data, record)
    run_headless(renderer, ("package", wms.ROOT / "examples/carton-4x6.vellum", "-o", package))
    if package_sha is not None:
        assert hashlib.sha256(package.read_bytes()).hexdigest() == package_sha, "publication package differs"
    rendered = run_headless(renderer, ("compile", package, "-f", "zpl", "--data", data, "-o", export))
    dry = run_headless(renderer, ("print", package, "--dry-run", "-f", "zpl", "--data", data))
    assert dry["status"] == "dry_run"
    assert dry["payload"]["sha256"] == rendered["sha256"] == wms.CARTON_SHA256
    assert hashlib.sha256(export.read_bytes()).hexdigest() == rendered["sha256"]
    return rendered


class WorkflowServiceContract(wms.CliTest):
    """The central owner provides the approved, disposable service and owns capture."""

    def test_print_admission_replay_and_exact_local_proof(self):
        api = os.environ["VELLUM_FIXTURE_API_URL"]
        url = urllib.parse.urlsplit(api)
        self.assertEqual(url.scheme, "http")
        self.assertIn(url.hostname, ("127.0.0.1", "::1"))
        publication = json.loads(os.environ["VELLUM_FIXTURE_PUBLICATION"])
        self.env = {
            **os.environ,
            "VELLUM_URL": api,
            "VELLUM_TOKEN": os.environ["VELLUM_FIXTURE_OPERATOR_TOKEN"],
        }
        mapping = json.loads(wms.MAPPING.read_text())
        mapping.update(
            source_id="f68a5fa6-925f-4762-862f-13f4207b7b86",
            tenant_id=os.environ["VELLUM_FIXTURE_TENANT_ID"],
            site_id=os.environ["VELLUM_FIXTURE_SITE_ID"],
            printer_id=os.environ["VELLUM_FIXTURE_PRINTER_ID"],
            revision_id=publication["revision_id"],
        )
        valid, invalid, second, _ = carton_rows()
        manifest = {
            **workflow_routes(mapping),
            "items": [as_item("carton", valid), as_item("peer", second), as_item("carton", invalid)],
        }
        directory = Path(os.environ["VELLUM_WORKFLOW_EVIDENCE_DIR"])
        directory.mkdir(exist_ok=False)
        source = directory / "workflow.json"
        snapshot = directory / "retained.json"
        receipts = directory / "outcomes.jsonl"
        write_manifest(source, manifest)
        proof = self.run_cli("prepare-workflow", "--snapshot", snapshot, source, code=2)
        prepared = proof[0]
        rendered = render_carton(directory, os.environ["VELLUM_WORKFLOW_VELLUM_BIN"],
                                 prepared["data"], publication["sha256"])

        first = self.run_cli("submit-workflow", "--retained", "--reports", receipts, snapshot, code=2)
        self.assertEqual([row["status"] for row in first], ["submitted", "rejected", "invalid_record"])
        self.assertFalse(first[0]["replayed"])
        self.assertEqual(first[1]["http_status"], 403)
        self.assertEqual(first[0]["idempotency_key"], prepared["idempotency_key"])
        self.assertEqual([json.loads(line) for line in receipts.read_text().splitlines()], first)
        self.assertEqual(snapshot.read_bytes(), source.read_bytes())

        sdk_file = directory / "sdk-replay.jsonl"
        sdk = subprocess.run([os.environ["VELLUM_WORKFLOW_SDK_BIN"], snapshot, sdk_file], env=self.env,
                             capture_output=True, text=True, timeout=20)
        self.assertEqual(sdk.returncode, 2, sdk.stderr)
        replay = [json.loads(line) for line in sdk.stdout.splitlines()]
        self.assertEqual(sdk_file.read_text(), sdk.stdout)
        self.assertEqual([row["status"] for row in replay], ["submitted", "rejected", "invalid_record"])
        self.assertTrue(replay[0]["replayed"])
        job_id = first[0]["job_id"]
        self.assertEqual(replay[0]["job_id"], job_id)
        self.assertEqual(replay[0]["idempotency_key"], first[0]["idempotency_key"])

        request = urllib.request.Request(
            f"{api}/v1/tenants/{mapping['tenant_id']}/jobs",
            data=json.dumps({**prepared["destination"], "data": prepared["data"]}).encode(),
            headers={"Authorization": f"Bearer {self.env['VELLUM_TOKEN']}",
                     "Idempotency-Key": prepared["idempotency_key"], "Content-Type": "application/json"},
            method="POST",
        )
        with urllib.request.urlopen(request, timeout=10) as response:
            self.assertEqual(response.status, 200)
            self.assertEqual(json.load(response), {"job_id": job_id})
        status, = self.run_cli("status", "--tenant", mapping["tenant_id"], job_id, code=0)
        self.assertEqual(status["content_sha256"], rendered["sha256"])
        self.assertEqual(status["content_length"], rendered["bytes"])
        self.assertEqual(status["revision_id"], publication["revision_id"])
        write_manifest(directory / "job.json", {"job_id": job_id, "content_sha256": rendered["sha256"]})


if __name__ == "__main__":
    if "VELLUM_WORKFLOW_EVIDENCE_DIR" in os.environ:
        wms.BINARY = Path(os.environ["VELLUM_INTEGRATIONS_BIN"]).resolve()
        target = "WorkflowServiceContract"
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("binary", type=Path)
        args = parser.parse_args()
        wms.BINARY = args.binary.resolve()
        target = "WorkflowContract"
    unittest.main(argv=[__file__], defaultTest=target, verbosity=2)

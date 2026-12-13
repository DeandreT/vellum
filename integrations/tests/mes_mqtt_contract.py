#!/usr/bin/env python3
"""Exercise MES intake against disposable Mosquitto and the client-only jobs fixture."""

import argparse
from contextlib import contextmanager
import json
from pathlib import Path
import selectors
import subprocess
import tempfile
import time
import unittest
import uuid

import wms_contract as wms


IMAGE = "eclipse-mosquitto@sha256:75d6662dee52c947dc9dd9c29f1d8d7ffef78ddaf38001caa09755681e8bbc98"
TOPIC = "mes/cell-07/work-order-released"


def docker(*arguments, data=None):
    return subprocess.run(["docker", *arguments], input=data, check=True,
                          capture_output=True, timeout=60).stdout


@contextmanager
def mosquitto(directory):
    config = directory / "mosquitto.conf"
    config.write_text(
        "listener 1883 0.0.0.0\nallow_anonymous true\nretain_available false\n"
        "max_packet_size 73728\nmax_inflight_messages 1\nlog_type all\n",
        encoding="utf-8",
    )
    container = docker(
        "run", "--detach", "--pull=never", "--label", "vellum.fixture=mes-mqtt",
        "--publish", "127.0.0.1::1883",
        "--mount", f"type=bind,src={config},dst=/mosquitto/config/mosquitto.conf,readonly",
        IMAGE,
    ).decode().strip()
    try:
        with subprocess.Popen(["docker", "logs", "--follow", container],
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as logs:
            try:
                with selectors.DefaultSelector() as selector:
                    selector.register(logs.stdout, selectors.EVENT_READ)
                    deadline = time.monotonic() + 20
                    output = b""
                    while selector.select(max(0, deadline - time.monotonic())):
                        chunk = logs.stdout.read1(4096)
                        if not chunk:
                            break
                        output += chunk
                        if b" running" in output:
                            break
                    else:
                        raise AssertionError(output.decode(errors="replace"))
                    assert b" running" in output, output
            finally:
                logs.terminate()
                logs.wait(timeout=10)
        endpoint = docker("port", container, "1883/tcp").decode().strip()
        yield container, "mqtt://" + endpoint
    finally:
        docker("rm", "--force", container)


class MesMqttContract(wms.CliTest):
    setUp = wms.Contract.setUp
    cleanup_fixture = wms.Contract.cleanup_fixture

    def test_mqtt_mes_retains_replays_and_rejects_bad_orders(self):
        mapping = json.loads(wms.LOOKUP_MAPPING.read_text())
        mapping["source_id"] = "640c6d70-54ca-4d8a-8c46-5486599c001f"
        mapping["item_key_column"] = "event_id"
        mapping["fields"]["order"]["column"] = "work_order_id"
        record = {
            **wms.TYPED_CARTON, "event_id": "WO-0107:1", "work_order_id": "WO-0107",
            "sequence": 1, "active": True, "units": 2, "total_grams": 250, "copies": 1,
        }
        with tempfile.TemporaryDirectory(prefix="vellum-mes-") as temporary:
            directory = Path(temporary)
            mapping_path = directory / "cell.json"
            mapping_path.write_text(json.dumps(mapping))
            archive = directory / "retained"
            archive.mkdir()
            with mosquitto(directory) as (container, broker):
                command = ("submit-mes-mqtt", "--broker", broker, "--client-id", "vellum-cell-07",
                           "--topic", TOPIC, "--mapping", mapping_path, "--archive", archive,
                           "--wait-seconds", "1")
                self.assertEqual(self.run_cli(*command, code=0), [])

                def send(item):
                    payload = json.dumps(item, ensure_ascii=False, indent=2).encode()
                    docker("exec", "-i", container, "mosquitto_pub", "-q", "1",
                           "-t", TOPIC, "-s", data=payload)
                    return payload

                payload = send(record)
                first, = self.run_cli(*command, code=0)
                self.assertFalse(first["replayed"])
                self.assertEqual(first["sequence"], 1)
                expected_key = uuid.uuid5(uuid.UUID(mapping["source_id"]), record["event_id"])
                self.assertEqual(first["idempotency_key"], str(expected_key))
                retained = Path(first["archive"])
                self.assertEqual((retained / "event.json").read_bytes(), payload)
                self.assertEqual((retained / "mapping.json").read_bytes(), mapping_path.read_bytes())
                self.assertEqual(json.loads((retained / "outcome.json").read_text()), first)
                data = self.fixture.jobs[expected_key][0]["data"]
                self.assertEqual(data["item_id"], {"type": "text", "value": "000042"})
                self.assertEqual(data["title"]["value"], wms.TYPED_CARTON["title"])
                self.assertEqual(data["due"], {"type": "date", "value": "2026-02-03"})
                self.assertEqual(data["weight_grams"], {"type": "integer", "value": 250})

                send(record)
                repeated, = self.run_cli(*command, code=0)
                self.assertTrue(repeated["replayed"])
                self.assertEqual(repeated["job_id"], first["job_id"])
                send({**record, "lot": "changed"})
                conflict, = self.run_cli(*command, code=2)
                self.assertEqual(conflict["http_status"], 409)
                self.assertEqual(conflict["idempotency_key"], first["idempotency_key"])

                requests = len(self.fixture.requests)
                send({**record, "event_id": "WO-0107:3", "sequence": 2})
                bad, = self.run_cli(*command, code=2)
                self.assertEqual(bad["status"], "invalid_record")
                self.assertIn("sequence", bad["error"])
                self.assertEqual(len(self.fixture.requests), requests)
                self.assertEqual(json.loads((Path(bad["archive"]) / "outcome.json").read_text()), bad)
                self.assertEqual(self.run_cli(*command, code=0), [])

                send({**record, "event_id": "WO-0107:2", "sequence": 2})
                self.fixture.drop_first_receipt = self.fixture.deny_replay = True
                failed, = self.run_cli(*command, code=2)
                self.assertEqual(failed["status"], "unconfirmed")
                self.fixture.deny_replay = False
                resumed, = self.run_cli(*command, code=0)
                self.assertTrue(resumed["broker_duplicate"])
                self.assertTrue(resumed["replayed"])
                self.assertEqual(resumed["idempotency_key"], failed["idempotency_key"])
                self.assertEqual(self.run_cli(*command, code=0), [])

            mapping_path.write_text("the producer mapping has changed")
            report = directory / "replay.json"
            replay, = self.run_cli("replay-mes-event", "--report", report, retained, code=0)
            self.assertTrue(replay["replayed"])
            self.assertEqual(replay["job_id"], first["job_id"])
            self.assertEqual(replay["idempotency_key"], first["idempotency_key"])
            requests = len(self.fixture.requests)
            self.assertEqual(self.run_cli("replay-mes-event", "--report", report, retained, code=1), [])
            self.assertEqual(len(self.fixture.requests), requests)
            self.assertEqual(json.loads(report.read_text()), replay)
            self.assertEqual(len(self.fixture.jobs), 2)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    wms.BINARY = args.binary.resolve()
    unittest.main(argv=[__file__], verbosity=2)

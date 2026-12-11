#!/usr/bin/env python3
"""Drive the production CLI against a task-owned JetStream and jobs fixture."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import socket
import subprocess
import tempfile
import time
import unittest

import wms_contract as wms


TOKEN = "synthetic-jetstream-token"
STREAM = "CARTONS"
CONSUMER = "vellum"
SUBJECT = "fixture.cartons"


class JetStreamFixture:
    def __init__(self, directory):
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            self.port = listener.getsockname()[1]
        self.server = subprocess.Popen(
            [SERVER, "-js", "-sd", directory, "-a", "127.0.0.1", "-p", str(self.port),
             "--auth", TOKEN],
            stderr=subprocess.PIPE,
        )
        try:
            self._wait_for_ready()
            self.request(f"$JS.API.STREAM.CREATE.{STREAM}", {
                "name": STREAM, "subjects": [SUBJECT], "storage": "file",
            })
            self.request(f"$JS.API.CONSUMER.DURABLE.CREATE.{STREAM}.{CONSUMER}", {
                "stream_name": STREAM,
                "config": {
                    "durable_name": CONSUMER, "ack_policy": "explicit",
                    "ack_wait": 45_000_000_000, "max_deliver": 2,
                },
            })
        except BaseException:
            self.close()
            raise

    def _wait_for_ready(self):
        import selectors

        with selectors.DefaultSelector() as ready:
            ready.register(self.server.stderr, selectors.EVENT_READ)
            deadline = time.monotonic() + 10
            logs = b""
            while ready.select(max(0, deadline - time.monotonic())):
                chunk = self.server.stderr.read1(4096)
                if not chunk:
                    break
                logs += chunk
                if b"Server is ready" in logs:
                    return
        raise AssertionError(f"JetStream did not start: {logs!r}")

    def close(self):
        self.server.terminate()
        self.server.wait(timeout=10)
        self.server.stderr.close()

    def request(self, subject, payload=b""):
        if not isinstance(payload, bytes):
            payload = json.dumps(payload).encode()
        with socket.create_connection(("127.0.0.1", self.port), timeout=5) as client:
            with client.makefile("rb") as reader:
                assert reader.readline().startswith(b"INFO ")
                credentials = json.dumps({"auth_token": TOKEN, "verbose": False})
                client.sendall(
                    f"CONNECT {credentials}\r\nSUB _INBOX.fixture 1\r\n"
                    f"PUB {subject} _INBOX.fixture {len(payload)}\r\n".encode()
                    + payload + b"\r\n"
                )
                delivery = reader.readline()
                assert delivery.startswith(b"MSG _INBOX.fixture "), delivery
                response = json.loads(reader.read(int(delivery.split()[-1])))
                assert "error" not in response, response
                return response

    def consumer_info(self):
        return self.request(f"$JS.API.CONSUMER.INFO.{STREAM}.{CONSUMER}")


class JetStreamContract(wms.CliTest):
    setUp = wms.Contract.setUp
    cleanup_fixture = wms.Contract.cleanup_fixture

    def test_terminal_settlement_and_delayed_replay_keep_exact_source_and_reports(self):
        payload = json.dumps({
            **wms.TYPED_CARTON, "active": True, "units": 2, "total_grams": 250, "copies": 1,
        }, ensure_ascii=False, indent=2).encode()
        invalid = b'{"invalid":'
        with tempfile.TemporaryDirectory() as temporary, ExitStack() as cleanup:
            directory = Path(temporary)
            archive = directory / "archive"
            archive.mkdir()
            broker = JetStreamFixture(directory / "nats")
            cleanup.callback(broker.close)
            self.env["VELLUM_EVENT_TOKEN"] = TOKEN
            command = (
                "submit-jetstream", "--mapping", wms.LOOKUP_MAPPING,
                "--broker", f"nats://127.0.0.1:{broker.port}", "--stream", STREAM,
                "--consumer", CONSUMER, "--archive", archive,
            )
            self.assertEqual(self.run_cli(*command, code=0), [])

            invalid_seq = broker.request(SUBJECT, invalid)["seq"]
            result, = self.run_cli(*command, code=2)
            self.assertEqual(result["status"], "invalid_record")
            self.assertEqual(result["stream_sequence"], invalid_seq)
            self.assertEqual(broker.consumer_info()["ack_floor"]["stream_seq"], invalid_seq)
            self.assertEqual(self.fixture.requests, [])

            seq = broker.request(SUBJECT, payload)["seq"]
            self.fixture.drop_first_receipt = True
            self.fixture.deny_replay = True
            deferred, = self.run_cli(*command, code=2)
            self.assertEqual(deferred["status"], "unconfirmed")
            self.assertEqual(deferred["stream_sequence"], seq)
            self.assertEqual(deferred["delivery_attempt"], 1)
            self.assertEqual(broker.consumer_info()["num_ack_pending"], 1)
            self.assertEqual(self.run_cli(*command, code=0), [])

            self.fixture.deny_replay = False
            time.sleep(5.1)
            replay, = self.run_cli(*command, code=0)
            self.assertTrue(replay["replayed"])
            self.assertEqual(replay["idempotency_key"], deferred["idempotency_key"])
            self.assertEqual(replay["stream_sequence"], seq)
            self.assertEqual(replay["delivery_attempt"], 2)
            self.assertEqual(broker.consumer_info()["ack_floor"]["stream_seq"], seq)
            self.assertEqual(broker.consumer_info()["num_ack_pending"], 0)
            self.assertEqual(self.run_cli(*command, code=0), [])

            evidence = {path.parent: json.loads(path.read_text())
                        for path in archive.glob("event-*/result.json")}
            self.assertCountEqual(list(evidence.values()), [result, deferred, replay])
            for path, report in evidence.items():
                expected = invalid if report["stream_sequence"] == invalid_seq else payload
                self.assertEqual((path / "source.json").read_bytes(), expected)
                if report == replay:
                    duplicate, = self.run_cli(
                        "submit-event", "--mapping", wms.LOOKUP_MAPPING, path / "source.json", code=0,
                    )
                    self.assertEqual(duplicate["job_id"], replay["job_id"])
            self.assertEqual(len(self.fixture.jobs), 1)
            self.assertEqual(self.fixture.requests, [self.fixture.requests[0]] * 4)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("nats_server", type=Path)
    args = parser.parse_args()
    wms.BINARY = args.binary.resolve()
    SERVER = args.nats_server.resolve()
    unittest.main(argv=[__file__], verbosity=2)

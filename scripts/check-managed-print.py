#!/usr/bin/env python3
"""Exercise the installed CLI and agent against disposable loopback fixtures."""

import argparse
import hashlib
import http.server
import json
import os
import pathlib
import shutil
import socket
import struct
import subprocess
import tempfile
import threading
import uuid
from contextlib import contextmanager


ROOT = pathlib.Path(__file__).resolve().parent.parent
JOB = "a0000000-0000-4000-8000-000000000001"
ATTEMPT = "a0000000-0000-4000-8000-000000000002"
PRINTER = "carton-capture"
CARTON_SHA = "c1a4c094c537d80ac46ba6624a174f3c8d501fe665a63eafcd2ea8a6411f7ed2"


def digest(payload):
    return hashlib.sha256(payload).hexdigest()


def invoke(args, ok=True):
    result = subprocess.run(args, capture_output=True, text=True, timeout=45)
    assert (result.returncode == 0) == ok, (args, result.stdout, result.stderr)
    return json.loads(result.stdout) if result.stdout else None


class SiteFixture(http.server.ThreadingHTTPServer):
    def __init__(self, payload, *, drop_claim=False, drop_receipt=False, bad_payload=False):
        super().__init__(("127.0.0.1", 0), SiteRequest)
        self.payload = payload
        self.bad_payload = bad_payload
        self.drop_claim = drop_claim
        self.drop_receipt = drop_receipt
        self.refuse_receipts = False
        self.claim_keys = []
        self.receipts = []
        self.payload_reads = 0
        self.claim = {
            "job_id": JOB,
            "attempt_id": ATTEMPT,
            "printer_id": PRINTER,
            "content_format": "zpl",
            "content_length": len(payload),
            "content_sha256": digest(payload),
        }

    def __enter__(self):
        self.worker = threading.Thread(target=self.serve_forever, daemon=True)
        self.worker.start()
        return self

    def __exit__(self, *_):
        self.shutdown()
        self.server_close()
        self.worker.join(timeout=5)

    @property
    def endpoint(self):
        return f"http://127.0.0.1:{self.server_port}"


class SiteRequest(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def send(self, status, body=b"", mime="application/json"):
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Content-Type", mime)
        self.end_headers()
        self.wfile.write(body)

    def authorized(self):
        if self.headers.get("Authorization") == "Bearer synthetic-site-fixture":
            return True
        self.send(401)
        return False

    def do_GET(self):
        if not self.authorized():
            return
        fixture = self.server
        if self.path == "/v1/agent/attempts":
            unresolved = [fixture.claim] if fixture.claim_keys and not fixture.receipts else []
            self.send(200, json.dumps(unresolved).encode())
        elif self.path == f"/v1/agent/attempts/{ATTEMPT}/payload":
            fixture.payload_reads += 1
            payload = fixture.payload
            if fixture.bad_payload:
                payload = b"!" + payload[1:]
            self.send(200, payload, "application/octet-stream")
        else:
            self.send(404)

    def do_POST(self):
        if not self.authorized():
            return
        if self.path != "/v1/agent/claims":
            return self.send(404)
        fixture = self.server
        key = uuid.UUID(self.headers["Idempotency-Key"])
        fixture.claim_keys.append(key)
        if len(fixture.claim_keys) == 1 and fixture.drop_claim:
            return  # The grant committed, but no response reached the agent.
        if key == fixture.claim_keys[0]:
            self.send(200, json.dumps(fixture.claim).encode())
        else:
            self.send(204)

    def do_PUT(self):
        if not self.authorized():
            return
        if self.path != f"/v1/agent/attempts/{ATTEMPT}/receipt":
            return self.send(404)
        fixture = self.server
        receipt = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if fixture.refuse_receipts:
            return self.send(503)
        if fixture.receipts and fixture.receipts[0] != receipt:
            return self.send(409)
        fixture.receipts.append(receipt)
        if len(fixture.receipts) == 1 and fixture.drop_receipt:
            return  # The receipt committed, but its acknowledgement was lost.
        self.send(204)


def commands(vellum, directory, fixture, destination, prepared=False):
    directory.mkdir()
    journal = directory / "journal.jsonl"
    token = directory / "token"
    token.write_text("synthetic-site-fixture\n", encoding="ascii")
    routes = directory / "routes.json"
    routes.write_text(
        json.dumps({PRINTER: {"format": "zpl", "destination": destination}}),
        encoding="utf-8",
    )
    connection = [
        "--endpoint", fixture.endpoint, "--agent-id", "site-a",
        "--token-file", token, "--allow-insecure-loopback",
    ]
    prefix = [vellum, "agent"]
    init = prefix + ["init", "--journal", journal] + connection
    if prepared:
        ledger = directory / "capture.bin"
        journal.touch(exist_ok=False)
        ledger.touch(exist_ok=False)
        init += ["--prepared-ledger", ledger]
    invoke(init)
    run = prefix + ["run", "--once", "--journal", journal, "--routes", routes] + connection
    status = prefix + ["status", "--journal", journal, "--job-id", JOB]
    return run, status, journal, connection


def capture_replay(vellum, directory, payload):
    capture = directory / "capture"
    capture.mkdir()
    with SiteFixture(payload, drop_claim=True, drop_receipt=True) as fixture:
        run, status, _, _ = commands(
            vellum, directory / "capture-agent", fixture,
            {"type": "capture_file", "directory": str(capture)},
        )
        invoke(run, ok=False)
        assert not list(capture.iterdir())
        invoke(run, ok=False)
        assert (capture / f"{JOB}.print").read_bytes() == payload
        invoke(run)
        assert len(fixture.claim_keys) == 2 and fixture.claim_keys[0] == fixture.claim_keys[1]
        assert fixture.receipts == [{"outcome": "captured"}] * 2
        assert fixture.payload_reads == 1
        record = invoke(status)
        assert record["outcome"]["evidence"]["kind"] == "capture_file"
        assert record["payload"]["sha256"] == CARTON_SHA
        invoke(run)  # A new claim key returns 204.
        invoke(run)  # A subsequent empty claim uses another key.
        assert len(set(fixture.claim_keys)) == 3
        assert list(capture.iterdir()) == [capture / f"{JOB}.print"]


def local_capture(vellum, directory, payload):
    capture = directory / "offline-capture"
    capture.mkdir()
    routes = directory / "offline-routes.json"
    routes.write_text(json.dumps({
        PRINTER: {"format": "zpl", "destination": {"type": "capture_file", "directory": str(capture)}},
    }), encoding="utf-8")
    args = [
        vellum, "print", ROOT / "examples/carton-4x6.vellum",
        "--data", ROOT / "examples/carton-data.json", "--route", PRINTER,
        "--routes", routes, "--journal", directory / "offline.jsonl", "--job-id", "carton-0042",
    ]
    first = invoke(args)
    assert first["outcome"]["evidence"]["kind"] == "capture_file"
    assert invoke(args) == first
    invoke(args + ["--format", "pdf"], ok=False)
    assert (capture / "carton-0042.print").read_bytes() == payload


def explicit_http_client(vellum, directory, payload):
    curl = pathlib.Path(shutil.which("curl")).resolve(strict=True)
    empty_path = directory / "empty-path"
    empty_path.mkdir()
    with SiteFixture(payload) as fixture:
        _, _, _, connection = commands(
            vellum, directory / "client-agent", fixture,
            {"type": "capture_file", "directory": str(directory)},
        )
        query = [vellum, "agent", "unresolved"] + connection
        invoke(query + ["--curl-path", "curl"], ok=False)
        result = subprocess.run(
            query + ["--curl-path", curl], env=dict(os.environ, PATH=str(empty_path)),
            capture_output=True, text=True, timeout=45,
        )
        assert result.returncode == 0 and json.loads(result.stdout) == [], result.stderr


def ipp_attribute(tag, name, value):
    return struct.pack(">BH", tag, len(name)) + name + struct.pack(">H", len(value)) + value


def ipp_request(data):
    attributes, offset = {}, 8
    while data[offset] != 3:
        tag = data[offset]
        offset += 1
        if tag < 0x10:
            continue
        size = struct.unpack_from(">H", data, offset)[0]
        offset += 2
        if size:
            name = data[offset:offset + size]
        offset += size
        size = struct.unpack_from(">H", data, offset)[0]
        offset += 2
        attributes[name] = data[offset:offset + size]
        offset += size
    return struct.unpack_from(">H", data, 2)[0], attributes, data[offset + 1:]


class IppCapture(http.server.BaseHTTPRequestHandler):
    """Minimal loopback IPP queue for exercising the installed lp client."""

    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def read_body(self):
        if self.headers.get("Transfer-Encoding") != "chunked":
            return self.rfile.read(int(self.headers["Content-Length"]))
        body = bytearray()
        while size := int(self.rfile.readline(), 16):
            body.extend(self.rfile.read(size))
            assert self.rfile.read(2) == b"\r\n"
        assert self.rfile.readline() == b"\r\n"
        return bytes(body)

    def do_POST(self):
        data = self.read_body()
        operation, attributes, document = ipp_request(data)
        self.server.operations.append(operation)
        port = self.server.server_port
        response = bytearray(data[:2] + b"\x00\x00" + data[4:8] + b"\x01")
        response += ipp_attribute(0x47, b"attributes-charset", b"utf-8")
        response += ipp_attribute(0x48, b"attributes-natural-language", b"en")
        if operation in (0x000B, 0x4002, 0x4005):  # Printer attributes / CUPS printer lookup.
            response += b"\x04"
            response += ipp_attribute(0x45, b"printer-uri-supported", f"ipp://127.0.0.1:{port}/printers/capture".encode())
            response += ipp_attribute(0x42, b"printer-name", b"capture")
            response += ipp_attribute(0x23, b"printer-state", struct.pack(">I", 3))
            response += ipp_attribute(0x22, b"printer-is-accepting-jobs", b"\x01")
            response += ipp_attribute(0x21, b"printer-type", struct.pack(">I", 0))
            response += ipp_attribute(0x49, b"document-format-supported", b"application/pdf")
            response += ipp_attribute(0x49, b"", b"application/vnd.cups-raw")
            response += ipp_attribute(0x49, b"", b"application/octet-stream")
        elif operation in (2, 5, 6):  # Print-Job, Create-Job, Send-Document.
            response += b"\x02"
            response += ipp_attribute(0x21, b"job-id", struct.pack(">I", 17))
            response += ipp_attribute(0x45, b"job-uri", f"ipp://127.0.0.1:{port}/jobs/17".encode())
            response += ipp_attribute(0x23, b"job-state", struct.pack(">I", 3))
            if document:
                self.server.documents.append((attributes.get(b"document-format"), document))
        else:
            response[2:4] = b"\x05\x01"  # server-error-operation-not-supported
        response += b"\x03"
        self.send_response(200)
        self.send_header("Content-Type", "application/ipp")
        self.send_header("Content-Length", str(len(response)))
        self.end_headers()
        self.wfile.write(response)


def cups_capture(vellum, directory, payload):
    template = ROOT / "examples/carton-4x6.vellum"
    data = ROOT / "examples/carton-data.json"
    pdf_path = directory / "carton.pdf"
    invoke([vellum, "compile", template, "--data", data, "--format", "pdf", "-o", pdf_path])
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), IppCapture) as queue:
        queue.documents = []
        queue.operations = []
        worker = threading.Thread(target=queue.serve_forever, daemon=True)
        worker.start()
        try:
            submission_ids = set()
            for mode, fmt in (("raw", "zpl"), ("driver", "pdf")):
                routes = directory / f"cups-{mode}.json"
                routes.write_text(json.dumps({
                    PRINTER: {
                        "format": fmt,
                        "destination": {
                            "type": f"cups_{mode}",
                            "server": f"127.0.0.1:{queue.server_port}",
                            "queue": "capture",
                            "tls": False,
                        },
                    },
                }), encoding="utf-8")
                args = [
                    vellum, "print", template, "--data", data, "--format", fmt,
                    "--route", PRINTER, "--routes", routes,
                    "--journal", directory / "cups.jsonl", "--job-id", f"cups-{mode}",
                ]
                try:
                    record = invoke(args)
                except AssertionError as error:
                    raise AssertionError(f"IPP operations reached: {queue.operations!r}") from error
                evidence = record["outcome"]["evidence"]
                assert evidence["kind"] == "queue_accepted", evidence
                assert evidence["spool_id"] == "capture-17", evidence
                submission_id = uuid.UUID(evidence["submission_id"])
                assert submission_id.version == 4 and submission_id not in submission_ids, evidence
                submission_ids.add(submission_id)
                assert invoke(args) == record
        finally:
            queue.shutdown()
            worker.join(timeout=5)
    assert queue.documents[0] == (b"application/vnd.cups-raw", payload)
    assert queue.documents[1] == (b"application/pdf", pdf_path.read_bytes())
    assert len(queue.documents) == 2


def rejects_corrupt_payload(vellum, directory, payload, prepared=False):
    destination = {"type": "capture_ledger"}
    capture = None
    if not prepared:
        capture = directory / "reject-capture"
        capture.mkdir()
        destination = {"type": "capture_file", "directory": str(capture)}
    with SiteFixture(payload, bad_payload=True) as fixture:
        run, _, journal, connection = commands(
            vellum, directory / "reject-agent", fixture, destination, prepared=prepared,
        )
        invoke(run, ok=False)
        if capture is not None:
            assert not list(capture.iterdir())
        assert not fixture.receipts
        assert invoke([vellum, "agent", "unresolved"] + connection) == [fixture.claim]
        new_journal = journal.with_suffix(".new")
        extra = []
        if prepared:
            new_ledger = journal.with_suffix(".new.bin")
            new_journal.touch(exist_ok=False)
            new_ledger.touch(exist_ok=False)
            extra = ["--prepared-ledger", new_ledger]
        invoke([vellum, "agent", "init", "--journal", new_journal] + extra + connection, ok=False)


def interrupted_handoff(vellum, directory, carton, prepared=False):
    # Force a blocked socket write after the sink sees real label bytes. The
    # inflated stream is fixture-only and never sent outside loopback.
    payload = carton * 40_000
    with SiteFixture(payload, drop_receipt=True) as fixture, socket.socket() as printer:
        printer.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 0 if os.name == "nt" else 4096)
        printer.bind(("127.0.0.1", 0))
        printer.listen()
        printer.settimeout(10)
        host, port = printer.getsockname()
        run, status, journal, _ = commands(
            vellum, directory / ("interrupt-prepared" if prepared else "interrupt-agent"),
            fixture, {"type": "raw_tcp", "address": f"{host}:{port}"}, prepared=prepared,
        )
        with subprocess.Popen(run, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as agent:
            try:
                stream, _ = printer.accept()
                with stream:
                    stream.settimeout(5)
                    assert stream.makefile("rb").read(len(carton)) == carton
                    assert agent.poll() is None
                    agent.kill()
                    agent.wait(timeout=5)
            finally:
                if agent.poll() is None:
                    agent.kill()
        with journal.open("ab") as file:
            file.write(b'{"event":"finished"')  # Simulate a torn final record.
        torn = journal.read_bytes()
        assert invoke(status)["outcome"] is None
        assert journal.read_bytes() == torn, "read-only inspection modified the journal"
        invoke(run, ok=False)  # Attempt receipt committed; acknowledgement lost.
        invoke(run)
        evidence = invoke(status)
        assert fixture.receipts == [{"outcome": "uncertain"}] * 2
        assert fixture.payload_reads == 1 and len(fixture.claim_keys) == 1
        assert evidence["outcome"]["status"] == "uncertain"
        printer.settimeout(0.15)
        try:
            duplicate, _ = printer.accept()
        except TimeoutError:
            pass
        else:
            duplicate.close()
            raise AssertionError("restarted agent opened a second printer connection")
        finding = invoke([
            vellum, "agent", "reconcile", "--journal", journal, "--job-id", JOB,
            "--disposition", "unresolved", "--note", "loopback captured the first label bytes",
        ])
        assert finding["reconciliation"][0]["disposition"] == "unresolved"
        assert finding["outcome"]["status"] == "uncertain"


def progressing_handoff(vellum, directory, carton, prepared=False):
    payload = carton * 40_000
    with SiteFixture(payload) as fixture, socket.socket() as printer:
        printer.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 0 if os.name == "nt" else 4096)
        printer.bind(("127.0.0.1", 0))
        printer.listen()
        printer.settimeout(15)
        host, port = printer.getsockname()
        run, status, _, _ = commands(
            vellum, directory / ("slow-prepared" if prepared else "slow-agent"),
            fixture, {"type": "raw_tcp", "address": f"{host}:{port}"}, prepared=prepared,
        )
        with subprocess.Popen(run, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as agent:
            try:
                stream, _ = printer.accept()
                with stream:
                    stream.settimeout(0.5)
                    progress = bytearray()
                    done = threading.Event()

                    def drain():
                        while not done.wait(0.03):
                            try:
                                data = stream.recv(2048)
                            except TimeoutError:
                                continue
                            if not data:
                                return
                            progress.extend(data)

                    worker = threading.Thread(target=drain, daemon=True)
                    worker.start()
                    try:
                        _, stderr = agent.communicate(timeout=8)
                        assert agent.returncode == 0, stderr
                    finally:
                        done.set()
                        worker.join(timeout=2)
                assert len(carton) < len(progress) < len(payload)
                assert progress[:len(carton)] == carton
            finally:
                if agent.poll() is None:
                    agent.kill()
        assert fixture.receipts == [{"outcome": "uncertain"}]
        assert invoke(status)["outcome"]["status"] == "uncertain"


def export_capture(vellum, journal, job_id, expected):
    result = subprocess.run(
        [vellum, "agent", "export-capture", "--journal", journal, "--job-id", job_id],
        capture_output=True, timeout=30,
    )
    if expected is None:
        assert result.returncode != 0 and not result.stdout
    else:
        assert result.returncode == 0 and result.stdout == expected, result.stderr


@contextmanager
def shared_ledger(ledger):
    if os.name == "nt":
        import ctypes
        import msvcrt

        class Overlapped(ctypes.Structure):
            _fields_ = [
                ("Internal", ctypes.c_void_p),
                ("InternalHigh", ctypes.c_void_p),
                ("Offset", ctypes.c_uint32),
                ("OffsetHigh", ctypes.c_uint32),
                ("hEvent", ctypes.c_void_p),
            ]

        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        with ledger.open("rb") as reader:
            handle = ctypes.c_void_p(msvcrt.get_osfhandle(reader.fileno()))
            ov = Overlapped()
            if not kernel32.LockFileEx(handle, 0x1, 0, 0xFFFFFFFF, 0xFFFFFFFF, ctypes.byref(ov)):
                raise ctypes.WinError(ctypes.get_last_error())
            try:
                yield
            finally:
                kernel32.UnlockFileEx(handle, 0, 0xFFFFFFFF, 0xFFFFFFFF, ctypes.byref(ov))
    else:
        import fcntl

        with ledger.open("rb") as reader:
            fcntl.flock(reader, fcntl.LOCK_SH | fcntl.LOCK_NB)
            yield


def prepared_site_replay(vellum, directory, payload):
    path = directory / "prepared-site"
    with SiteFixture(payload, drop_claim=True, drop_receipt=True) as fixture:
        run, status, journal, _ = commands(
            vellum, path, fixture, {"type": "capture_ledger"}, prepared=True,
        )
        ledger = path / "capture.bin"
        initial_journal, initial_ledger = journal.read_bytes(), ledger.read_bytes()
        with shared_ledger(ledger):
            invoke(run, ok=False)
        assert not fixture.claim_keys and not fixture.payload_reads and not fixture.receipts
        assert journal.read_bytes() == initial_journal and ledger.read_bytes() == initial_ledger

        invoke(run, ok=False)  # Claim response lost; retry must be the same key.
        pending_claim = journal.read_bytes()
        with shared_ledger(ledger):
            invoke(run, ok=False)
        assert len(fixture.claim_keys) == 1 and not fixture.payload_reads and not fixture.receipts
        assert journal.read_bytes() == pending_claim and ledger.read_bytes() == initial_ledger

        invoke(run, ok=False)  # Durable capture and receipt; ACK was lost.
        original = ledger.read_bytes()
        evidence = invoke(status)["outcome"]["evidence"]
        assert evidence["kind"] == "capture_ledger"
        assert original[evidence["offset"] + 64:] == payload
        assert fixture.receipts == [{"outcome": "captured"}]
        export_capture(vellum, journal, JOB, payload)
        ledger.write_bytes(original[:-1] + bytes([original[-1] ^ 1]))
        invoke(run, ok=False)
        export_capture(vellum, journal, JOB, None)
        assert fixture.receipts == [{"outcome": "captured"}]
        ledger.write_bytes(original)
        with shared_ledger(ledger):
            export_capture(vellum, journal, JOB, payload)
            invoke(run)  # Replay the captured receipt without append access.
        invoke(run)  # Already acknowledged; no grant to send.
        assert ledger.read_bytes() == original
        assert fixture.payload_reads == 1
        assert len(fixture.claim_keys) == 3 and fixture.claim_keys[0] == fixture.claim_keys[1]
        assert fixture.receipts == [{"outcome": "captured"}] * 2


def prepared_site_interrupted(vellum, directory, payload):
    path = directory / "prepared-site-interrupted"
    with SiteFixture(payload) as fixture:
        fixture.refuse_receipts = True
        run, status, journal, _ = commands(
            vellum, path, fixture, {"type": "capture_ledger"}, prepared=True,
        )
        invoke(run, ok=False)
        assert not fixture.receipts
        ledger = path / "capture.bin"
        full_append = ledger.read_bytes()
        assert full_append.endswith(payload)
        lines = journal.read_bytes().splitlines(keepends=True)
        assert json.loads(lines[-1])["event"] == "finished"
        started = b"".join(lines[:-1])
        partial_append = full_append[:-len(payload) // 2]
        journal.write_bytes(started)
        ledger.write_bytes(partial_append)
        assert invoke(status)["outcome"] is None
        fixture.refuse_receipts = False
        with shared_ledger(ledger):
            invoke(run, ok=False)
        assert not fixture.receipts and invoke(status)["outcome"] is None
        assert journal.read_bytes() == started and ledger.read_bytes() == partial_append
        invoke(run)
        assert ledger.read_bytes() == partial_append
        assert fixture.payload_reads == 1 and len(fixture.claim_keys) == 1
        assert fixture.receipts == [{"outcome": "uncertain"}]
        assert invoke(status)["outcome"]["status"] == "uncertain"
        finished = json.loads(journal.read_bytes().splitlines()[-2])
        assert finished["event"] == "finished" and finished["ledger_end"] == len(partial_append)
        export_capture(vellum, journal, JOB, None)


def prepared_local_recovery(vellum, directory, payload):
    path = directory / "prepared-local"
    path.mkdir()
    journal = path / "journal.jsonl"
    ledger = path / "capture.bin"
    routes = path / "routes.json"
    routes.write_text(json.dumps({
        PRINTER: {"format": "zpl", "destination": {"type": "capture_ledger"}},
    }), encoding="utf-8")
    args = [
        vellum, "print", ROOT / "examples/carton-4x6.vellum",
        "--data", ROOT / "examples/carton-data.json", "--route", PRINTER,
        "--routes", routes, "--prepared", "--journal", journal,
    ]
    first_args = args + ["--job-id", "first"]
    second_args = args + ["--job-id", "second"]
    prepare = [vellum, "agent", "prepare-local", "--journal", journal, "--ledger", ledger]
    invoke(first_args, ok=False)
    assert not journal.exists() and not ledger.exists()
    journal.touch(exist_ok=False)
    invoke(first_args, ok=False)
    assert journal.read_bytes() == b""
    invoke(prepare, ok=False)
    assert journal.read_bytes() == b""
    ledger.touch(exist_ok=False)
    invoke(prepare)
    initial_journal = journal.read_bytes()
    initial_ledger = ledger.read_bytes()
    invoke(prepare, ok=False)
    assert journal.read_bytes() == initial_journal and ledger.read_bytes() == initial_ledger

    first = invoke(first_args)
    first_history = journal.read_bytes()
    first_capture = ledger.read_bytes()
    assert invoke(first_args) == first
    assert ledger.read_bytes() == first_capture
    second = invoke(second_args)
    both_captures = ledger.read_bytes()
    first_offset = first["outcome"]["evidence"]["offset"]
    second_offset = second["outcome"]["evidence"]["offset"]
    assert both_captures[first_offset + 64:second_offset] == payload
    assert both_captures[second_offset + 64:] == payload
    assert both_captures[first_offset:first_offset + 64] != both_captures[second_offset:second_offset + 64]
    ledger.write_bytes(
        both_captures[:first_offset] + both_captures[second_offset:second_offset + 64]
        + both_captures[first_offset + 64:]
    )
    export_capture(vellum, journal, "first", None)  # Identical bytes, wrong record identity.
    ledger.write_bytes(both_captures)

    complete_history = journal.read_bytes()
    lines = complete_history.splitlines(keepends=True)
    assert json.loads(lines[-1])["event"] == "finished"
    assert json.loads(lines[-1])["job_id"] == "second"
    # Simulate losing the terminal write after the capture append reached disk.
    torn = b"".join(lines[:-1]) + lines[-1][:12]
    journal.write_bytes(torn)
    status = [vellum, "agent", "status", "--journal", journal, "--job-id", "second"]
    assert invoke(status)["outcome"] is None and journal.read_bytes() == torn
    invoke(second_args, ok=False)
    assert invoke(status)["outcome"]["status"] == "uncertain"
    assert ledger.read_bytes() == both_captures
    export_capture(vellum, journal, "first", payload)
    export_capture(vellum, journal, "second", None)

    # A cleanly truncated journal prefix cannot treat the unmatched committed
    # ledger tail as a fresh history, even though both capture payloads match.
    known_history = journal.read_bytes()
    journal.write_bytes(first_history)
    invoke(second_args, ok=False)
    assert journal.read_bytes() == first_history and ledger.read_bytes() == both_captures
    journal.write_bytes(known_history)
    invalid_history = known_history + b'{"event":"bad-record"}\n'
    journal.write_bytes(invalid_history)
    invoke(status, ok=False)
    invoke(first_args, ok=False)
    assert journal.read_bytes() == invalid_history and ledger.read_bytes() == both_captures
    journal.write_bytes(known_history)
    other_journal = path / "other.jsonl"
    other_ledger = path / "other.bin"
    other_journal.touch(exist_ok=False)
    other_ledger.touch(exist_ok=False)
    invoke([vellum, "agent", "prepare-local", "--journal", other_journal, "--ledger", other_ledger])
    other_header = other_ledger.read_bytes()
    assert len(other_header) == len(initial_ledger) and other_header != initial_ledger
    wrong_pair = other_header + both_captures[len(other_header):]
    for damaged in (b"", both_captures[:-1], wrong_pair):
        ledger.write_bytes(damaged)
        invoke(first_args, ok=False)
        assert journal.read_bytes() == known_history and ledger.read_bytes() == damaged
    ledger.unlink()
    invoke(first_args, ok=False)
    assert not ledger.exists() and journal.read_bytes() == known_history


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("vellum", type=pathlib.Path, help="path to the native vellum executable")
    parser.add_argument("--scratch", type=pathlib.Path, help="parent directory for the disposable fixture")
    parser.add_argument("--cups", action="store_true", help="also exercise Linux lp against a loopback IPP capture queue")
    parser.add_argument("--prepared", action="store_true", help="also exercise preallocated journals and capture ledgers")
    options = parser.parse_args()
    vellum = options.vellum.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="vellum-managed-print-", dir=options.scratch) as temporary:
        directory = pathlib.Path(temporary)
        carton = directory / "carton.zpl"
        invoke([
            vellum, "compile", ROOT / "examples/carton-4x6.vellum", "--data",
            ROOT / "examples/carton-data.json", "--dpi", "203", "--format", "zpl", "-o", carton,
        ])
        payload = carton.read_bytes()
        assert (len(payload), digest(payload)) == (544, CARTON_SHA)
        if os.name == "nt":
            options.prepared = True
            prepared_site_replay(vellum, directory, payload)
            prepared_site_interrupted(vellum, directory, payload)
            prepared_local_recovery(vellum, directory, payload)
            rejects_corrupt_payload(vellum, directory, payload, prepared=True)
            interrupted_handoff(vellum, directory, payload, prepared=True)
            progressing_handoff(vellum, directory, payload, prepared=True)
        else:
            local_capture(vellum, directory, payload)
            explicit_http_client(vellum, directory, payload)
            if options.cups:
                cups_capture(vellum, directory, payload)
            capture_replay(vellum, directory, payload)
            rejects_corrupt_payload(vellum, directory, payload)
            interrupted_handoff(vellum, directory, payload)
            progressing_handoff(vellum, directory, payload)
            if options.prepared:
                prepared_site_replay(vellum, directory, payload)
                prepared_site_interrupted(vellum, directory, payload)
                prepared_local_recovery(vellum, directory, payload)
    print("Managed print: exact carton capture, claim/receipt replay, digest rejection, "
          "interrupted handoff without a second printer connection, and a bounded slow handoff.")
    if options.cups:
        print("CUPS: installed lp submitted one RAW and one driver-queue job to the IPP capture fixture.")
    if options.prepared:
        print("Prepared storage: receipt replay and export verify the range; torn/missing/damaged state never appends another job.")


if __name__ == "__main__":
    main()

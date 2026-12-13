#!/usr/bin/env python3
"""Check two installed Linux agents using private journals and loopback capture."""

import argparse
import base64
import json
from pathlib import Path
import runpy
import subprocess
import tempfile
import time
import uuid


HERE = Path(__file__).resolve().parent
MANAGED = runpy.run_path(str(HERE / "check-managed-print.py"))
JOB, ATTEMPT = MANAGED["JOB"], MANAGED["ATTEMPT"]
PAYLOAD = b"^XA^FO20,20^FDagent version fixture^FS^XZ"


def command(binary, args, error=None, binary_output=False):
    result = subprocess.run(
        [binary, *args], capture_output=True, timeout=35,
    )
    if error:
        assert result.returncode != 0 and error.encode() in result.stderr, result.stderr
        assert not result.stdout, result.stdout
    else:
        assert result.returncode == 0, result.stderr
    if binary_output:
        return result.stdout
    return json.loads(result.stdout) if result.stdout else None


def records(journal):
    return [json.loads(line) for line in journal.read_bytes().splitlines()]


def state(output):
    stat = output.stat()
    return (output.read_bytes(), stat.st_ino, stat.st_mtime_ns)


def site(root, fixture, creator, prepared=False):
    capture = root.with_name(root.name + "-captures")
    capture.mkdir(mode=0o700)
    destination = {"type": "capture_ledger"} if prepared else {
        "type": "capture_file", "directory": str(capture),
    }
    run, status, journal, _ = MANAGED["commands"](
        creator, root, fixture, destination, prepared=prepared,
    )
    header = records(journal)[0]
    assert header["version"] == (2 if prepared else 1)
    return run[1:], status[1:], journal, capture


def assert_receipt(status, outcome):
    assert status["job_id"] == JOB and status["attempt_id"] == ATTEMPT
    assert status["payload"]["sha256"] == MANAGED["digest"](PAYLOAD)
    assert status["outcome"]["status"] == outcome


def v1_receipt_replay(root, sender, receiver, label):
    with MANAGED["SiteFixture"](PAYLOAD, drop_receipt=True) as fixture:
        run, status, journal, capture = site(root, fixture, creator=sender)
        command(sender, run, error="site service request did not complete")
        before = journal.read_bytes()
        entry = command(sender, status)
        assert_receipt(entry, "submitted")
        assert command(receiver, status) == entry and journal.read_bytes() == before
        output = capture / f"{JOB}.print"
        captured = state(output)
        assert captured[0] == PAYLOAD
        assert len(fixture.claim_keys) == fixture.payload_reads == 1
        assert fixture.receipts == [{"outcome": "captured"}]

        command(receiver, run)
        assert fixture.receipts == [{"outcome": "captured"}] * 2
        assert len(fixture.claim_keys) == fixture.payload_reads == 1
        assert records(journal)[-1]["event"] == "acknowledged"
        assert journal.read_bytes().startswith(before)
        assert command(sender, status) == command(receiver, status) == entry

        # Re-select the original agent after recovery. Its next claim is empty.
        command(sender, run)
        assert len(set(fixture.claim_keys)) == 2 and fixture.payload_reads == 1
        assert fixture.receipts == [{"outcome": "captured"}] * 2
        assert list(capture.iterdir()) == [output] and state(output) == captured
        assert command(sender, status) == entry
        assert sum(r["event"] == "started" for r in records(journal)) == 1
        print(f"{label}: exact v1 receipt replayed; returning to the original agent polls with no second capture.")


def pending_grant(root, old, new):
    with MANAGED["SiteFixture"](PAYLOAD, drop_claim=True) as fixture:
        run, status, journal, capture = site(root, fixture, old)
        command(old, run, error="site service request did not complete")
        before = journal.read_bytes()
        assert not list(capture.iterdir()) and not fixture.payload_reads
        assert records(journal)[-1]["key"] == str(fixture.claim_keys[0])
        command(new, run)
        assert fixture.claim_keys == [fixture.claim_keys[0]] * 2
        assert fixture.payload_reads == 1 and fixture.receipts == [{"outcome": "captured"}]
        assert journal.read_bytes().startswith(before)
        assert (capture / f"{JOB}.print").read_bytes() == PAYLOAD
        assert_receipt(command(old, status), "submitted")
        assert command(old, status) == command(new, status)
        print("Old → new after lost grant response: same durable claim key, one payload and capture.")


def v1_unresolved(root, old, new):
    with MANAGED["SiteFixture"](PAYLOAD) as fixture:
        fixture.refuse_receipts = True
        run, status, journal, capture = site(root, fixture, old)
        command(old, run, error="HTTP 503")
        assert not fixture.receipts
        output = capture / f"{JOB}.print"
        captured = state(output)
        assert captured[0] == PAYLOAD

        lines = journal.read_bytes().splitlines(keepends=True)
        assert json.loads(lines[-2])["event"] == "started"
        assert json.loads(lines[-1])["event"] == "finished"
        # Simulate an interrupted upgrade over a surviving, partial terminal
        # write after the real old agent captured the bytes. Preserve START.
        prefix = b"".join(lines[:-1])
        torn = prefix + lines[-1][:12]
        journal.write_bytes(torn)
        unresolved = command(new, status)
        assert unresolved["attempt_id"] == ATTEMPT and unresolved["outcome"] is None
        assert command(old, status) == unresolved and journal.read_bytes() == torn
        command(new, run, error="HTTP 503")
        recovered = command(new, status)
        assert_receipt(recovered, "uncertain")
        assert journal.read_bytes().startswith(prefix) and not fixture.receipts
        assert command(old, status) == recovered

        # Simulate failure of the new deployment before sending its receipt.
        # Roll the binary back without rolling the journal back.
        fixture.refuse_receipts = False
        command(old, run)
        assert fixture.receipts == [{"outcome": "uncertain"}]
        assert records(journal)[-1]["event"] == "acknowledged"
        assert command(old, status) == command(new, status) == recovered
        assert len(fixture.claim_keys) == fixture.payload_reads == 1
        assert list(capture.iterdir()) == [output] and state(output) == captured
        print("Old → new → old with a torn v1 terminal: START survived; the old agent acknowledged uncertain without resending.")


def prepared_refusal(root, old, new):
    with MANAGED["SiteFixture"](PAYLOAD, drop_receipt=True) as fixture:
        run, status, journal, capture = site(root, fixture, new, prepared=True)
        ledger = root / "capture.bin"
        command(new, run, error="site service request did not complete")
        assert len(fixture.claim_keys) == fixture.payload_reads == 1
        assert fixture.receipts == [{"outcome": "captured"}]
        before, contents = journal.read_bytes(), ledger.read_bytes()
        entry = command(new, status)
        assert_receipt(entry, "submitted")
        export = ["agent", "export-capture", "--journal", journal, "--job-id", JOB]
        assert command(new, export, binary_output=True) == PAYLOAD

        command(old, status, error="invalid print journal transition")
        command(old, run, error="invalid print journal transition")
        assert journal.read_bytes() == before and ledger.read_bytes() == contents
        assert len(fixture.claim_keys) == fixture.payload_reads == 1
        assert fixture.receipts == [{"outcome": "captured"}]

        # A partial recovery that omitted the ledger must not create a new
        # history or acknowledge the saved receipt without its capture.
        offline = ledger.with_name("held-capture.bin")
        ledger.rename(offline)
        command(new, run, error="prepared print storage is unavailable")
        assert not ledger.exists() and offline.read_bytes() == contents
        assert journal.read_bytes() == before and fixture.receipts == [{"outcome": "captured"}]
        offline.rename(ledger)

        command(new, run)
        assert command(new, status) == entry
        assert command(new, export, binary_output=True) == PAYLOAD
        assert journal.read_bytes().startswith(before) and ledger.read_bytes() == contents
        assert records(journal)[-1]["event"] == "acknowledged"
        assert len(fixture.claim_keys) == fixture.payload_reads == 1
        assert fixture.receipts == [{"outcome": "captured"}] * 2 and not list(capture.iterdir())
        print("Prepared v2: old agent refused without mutation; missing ledger held recovery; restoring the pair and new binary replayed the exact capture.")


class OfflineRequest(MANAGED["SiteRequest"]):
    """Supply only the checkout and receipt endpoints to the real offline CLI."""

    def do_POST(self):
        if not self.authorized():
            return
        if self.path != f"/v1/agent/offline/{JOB}/checkout":
            return self.send(404)
        binding = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.bindings.append(binding)
        now = time.time_ns() // 1_000_000
        manifest = {
            **binding, "attempt_id": ATTEMPT, "reservation_job_id": JOB,
            "not_before_unix_ms": now - 1000, "expires_unix_ms": now + 300_000,
            "content_format": "zpl", "content_length": len(PAYLOAD),
            "content_sha256": MANAGED["digest"](PAYLOAD), "serial_values": ["000042"],
        }
        self.send(200, json.dumps({
            "manifest": manifest, "payload": base64.b64encode(PAYLOAD).decode("ascii"),
        }).encode())

    def do_PUT(self):
        if not self.authorized():
            return
        if self.path != f"/v1/agent/offline/{JOB}/receipt":
            return self.send(404)
        self.server.receipts.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
        if len(self.server.receipts) > 1:
            self.send(204)  # Lose the first acknowledgement.


def offline_refusal(root, old, new, prepared):
    peer = MANAGED["SiteFixture"](PAYLOAD)
    peer.RequestHandlerClass = OfflineRequest
    peer.bindings = []
    with peer:
        run, status, journal, capture = site(root, peer, new, prepared)
        selection = {
            "job_id": JOB, "request_key": str(uuid.uuid4()),
            "scope": {
                **{key: str(uuid.uuid4()) for key in (
                    "tenant_id", "site_id", "agent_id", "requested_by", "revision_id",
                )},
                "revision_sha256": MANAGED["digest"](b"synthetic revision"),
                "printer_id": MANAGED["PRINTER"], "stock_id": "carton-4x6",
            },
        }
        request = root / "order.json"
        request.write_text(json.dumps(selection), encoding="utf-8")
        connection = run[run.index("--endpoint"):]
        order = ["--journal", journal, "--routes", root / "routes.json", "--request", request]
        stage = ["agent", "offline", "stage", *order, *connection]
        submit = ["agent", "offline", "print", *order]
        sync = ["agent", "offline", "sync", "--journal", journal, *connection]
        manifest = command(new, stage)
        assert [r["event"] for r in records(journal)][-2:] == ["offline_journal", "offline_prepared"]
        entry = command(new, submit)
        assert_receipt(entry, "submitted")
        command(new, sync, error="site service request did not complete")
        receipt = {
            "journal_id": manifest["journal_id"], "outcome": "captured",
            "started_unix_ms": entry["started_unix_ms"], "finished_unix_ms": entry["finished_unix_ms"],
        }
        assert peer.receipts == [receipt]
        output = root / "capture.bin" if prepared else capture / f"{JOB}.print"
        before, captured = state(journal), state(output)
        if prepared:
            export = ["agent", "export-capture", "--journal", journal, "--job-id", JOB]
            assert command(new, export, binary_output=True) == PAYLOAD
        else:
            assert captured[0] == PAYLOAD
        for args in (status, run):
            command(old, args, error="unknown variant `offline_journal`")
            assert state(journal) == before and state(output) == captured
            assert peer.receipts == [receipt]

        assert command(new, status) == command(new, submit) == entry
        assert command(new, sync) == {"reconciled": 1}
        assert command(new, sync) == {"reconciled": 0}
        assert peer.bindings == [{"journal_id": manifest["journal_id"], "selection": selection}]
        assert peer.receipts == [receipt, receipt] and not peer.payload_reads
        assert journal.read_bytes().startswith(before[0])
        assert [r["event"] for r in records(journal)][-3:] == ["started", "finished", "acknowledged"]
        assert state(output) == captured and list(capture.iterdir()) == ([] if prepared else [output])
        print(f"{root.name}: old reader refused offline events unchanged; new reader replayed only the receipt.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("old", type=Path)
    parser.add_argument("new", type=Path)
    parser.add_argument("--scratch", type=Path, required=True)
    parser.add_argument("--boundary", choices=["connected", "prepared", "offline"], required=True)
    args = parser.parse_args()
    if not __debug__:
        parser.error("run with Python assertions enabled")
    old, new = args.old.resolve(strict=True), args.new.resolve(strict=True)
    hashes = [MANAGED["digest"](binary.read_bytes()) for binary in (old, new)]
    if hashes[0] == hashes[1]:
        parser.error("provide distinct older and newer binaries")
    print(f"SHA-256 old={hashes[0]} new={hashes[1]}")
    with tempfile.TemporaryDirectory(prefix="agent-upgrade-", dir=args.scratch.resolve(strict=True)) as directory:
        root = Path(directory)
        v1_receipt_replay(root / "upgrade", old, new, "Old → new")
        v1_receipt_replay(root / "rollback", new, old, "New → old")
        pending_grant(root / "pending", old, new)
        v1_unresolved(root / "torn", old, new)
        if args.boundary == "prepared":
            prepared_refusal(root / "prepared", old, new)
        elif args.boundary == "offline":
            offline_refusal(root / "offline-file", old, new, False)
            offline_refusal(root / "offline-pair", old, new, True)


if __name__ == "__main__":
    main()

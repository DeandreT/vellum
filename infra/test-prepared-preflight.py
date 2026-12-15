"""Exercise restore decisions against disposable, CLI-written connected histories."""

import errno
import json
import os
import runpy
import socket
import subprocess
import sys
import tempfile
from pathlib import Path
from unittest.mock import patch


HERE = Path(__file__).resolve().parent
site = runpy.run_path(str(HERE.parent / "scripts/check-managed-print.py"))
digest = site["digest"]
invoke = site["invoke"]


def check_retained_paths(root, journal, ledger, command):
    copy_retained = runpy.run_path(str(HERE / "restore-preflight.py"))["copy_retained"]
    output = root / "copy"
    def refused():
        result = subprocess.run(command, capture_output=True, timeout=15)
        assert result.returncode == 1 and not result.stdout and b"Keep the restore hold" in result.stderr

    for member in (journal, ledger):
        target = root / member.name
        member.rename(target)
        for link in (target, root / "missing"):
            member.symlink_to(link)
            # Identical approved bytes behind a link must fail just like a
            # dangling link. Neither case may perform a following stat first.
            with patch("os.stat", side_effect=AssertionError("path metadata probe")):
                try:
                    copy_retained(member, output)
                except OSError as error:
                    assert error.errno == errno.ELOOP, error
                else:
                    raise AssertionError("opened retained link")
            assert not output.exists()
            refused()
            member.unlink()
        member.hardlink_to(target)
        refused()
        member.unlink()
        os.mkfifo(member)
        refused()
        member.unlink()
        target.rename(member)

    alias = root / "alias"
    alias.symlink_to(journal.parent, target_is_directory=True)
    try:
        copy_retained(alias / journal.name, output)
    except OSError as error:
        assert error.errno in (errno.ELOOP, errno.ENOTDIR), error
    else:
        raise AssertionError("followed linked journal directory")

    # Switching the path after descriptor validation cannot switch the bytes.
    expected = journal.read_bytes()
    original_fstat = os.fstat

    def replace_after_stat(fd):
        info = original_fstat(fd)
        journal.rename(root / "saved")
        journal.symlink_to(ledger)
        return info

    with patch("os.fstat", side_effect=replace_after_stat):
        copy_retained(journal, output)
    assert output.read_bytes() == expected
    journal.unlink()
    (root / "saved").rename(journal)
    print("Retained links and pipes refused; path replacement did not change the copied bytes.")


def check(agent, inventory, payload, root):
    retained = root / "retained"
    retained.mkdir()
    journal = retained / "site-a.jsonl"
    ledger = retained / "site-a.ledger"
    review = retained / "inventory.json"
    command = [sys.executable, HERE / "restore-preflight.py", "--agent", agent,
               "--evidence", review, "--journals", retained, "--payload", payload]

    def examine(history, data, denial=None, *, target=inventory["job"], **pins):
        journal.write_bytes(history)
        ledger.unlink(missing_ok=True)
        if data is not None:
            ledger.write_bytes(data)
        header = json.loads(history.splitlines()[0])
        gateway = dict(id="site-a", endpoint=header["scope"]["endpoint"], sha256=digest(history),
                       ledgerId=header["prepared"]["id"], ledgerSha256=digest(data or b""))
        gateway.update(pins)
        review.write_text(json.dumps(dict(inventory, job=target, gateways=[gateway])))
        result = subprocess.run(command, capture_output=True, timeout=15)
        assert journal.read_bytes() == history
        assert ledger.read_bytes() == data if data is not None else not ledger.exists()
        if denial:
            assert result.returncode == 1 and not result.stdout and denial in result.stderr.decode(), result
            return
        assert result.returncode == 0, result.stderr
        candidate = json.loads(result.stdout)
        assert candidate["disposition"] == "reviewed_no_handoff_candidate"
        bound = {key: inventory[key] for key in (
            "instance", "restoredHost", "sourceEpoch", "closedEpoch", "job", "payloadSha256", "payloadBytes",
        )}
        bound["gateways"] = [gateway]
        assert candidate["journalRef"] == "preflight/" + digest(
            json.dumps(bound, sort_keys=True, separators=(",", ":")).encode())
        return candidate

    content = b"^XA^FO10,10^FDRecovery fixture^FS^XZ"
    with site["SiteFixture"](content, drop_receipt=True) as fixture:
        run, status, source, _ = site["commands"](
            agent, root / "connected", fixture, {"type": "capture_ledger"}, prepared=True)
        original = source.with_name("capture.bin")
        empty = original.read_bytes()
        invoke(run, ok=False)
        pending, captured = source.read_bytes(), original.read_bytes()
        assert invoke(status)["outcome"]["evidence"]["kind"] == "capture_ledger"
        examine(pending, captured, "unresolved claim or receipt")
        # A fresh process must still be able to retry only the durable receipt.
        invoke(run)
        assert fixture.receipts == [{"outcome": "captured"}] * 2
        assert len(fixture.claim_keys) == fixture.payload_reads == 1
        assert original.read_bytes() == captured
        complete = source.read_bytes()

    # Keep the header verbatim but take its original directory out of reach.
    source.parent.rename(root / "disconnected")
    accepted = examine(complete, captured)
    check_retained_paths(root, journal, ledger, command)
    assert examine(complete, captured) == accepted
    examine(complete, captured, "possible handoff", target=site["JOB"])
    examine(complete, None, "missing, unreadable or malformed")
    examine(complete, captured, "ledger digest differs", ledgerSha256=digest(empty))
    examine(complete, captured, "ledger identity", ledgerId=site["ATTEMPT"])
    examine(complete, captured + b"x", "uncommitted bytes")
    examine(complete, captured[:-1], "capture payload differs")
    examine(complete, captured[:-1] + b"!", "capture payload differs")
    examine(complete, empty + b"!" + captured[len(empty)+1:], "attempt marker differs")
    examine(complete.replace(site["ATTEMPT"].encode(), inventory["job"].encode()),
            captured, "attempt marker differs")
    examine(complete + b"{", captured, "incomplete record")
    started = b"".join(pending.splitlines(keepends=True)[:-1])
    assert json.loads(started.splitlines()[-1])["event"] == "started"
    for tail in (empty, captured[:-2], captured):
        examine(started, tail, "unresolved claim or receipt")

    # This helper exercises the actual restart path after a partial append.
    site["prepared_site_interrupted"](agent, root, content)
    interrupted = root / "prepared-site-interrupted"
    partial = (interrupted / "capture.bin").read_bytes()
    examine(complete, partial, "header does not match")
    examine((interrupted / "journal.jsonl").read_bytes(), partial, "no confirmed submission")

    # Stream submissions leave only a tag. The sink is a private loopback socket.
    with site["SiteFixture"](content) as fixture, socket.socket() as sink:
        sink.bind(("127.0.0.1", 0))
        sink.listen()
        sink.settimeout(5)
        run, _, source, _ = site["commands"](agent, root / "stream", fixture, {
            "type": "raw_tcp", "address": f"127.0.0.1:{sink.getsockname()[1]}",
        }, prepared=True)
        invoke(run)
        with sink.accept()[0] as stream:
            stream.settimeout(5)
            assert stream.makefile("rb").read() == content
        marker = source.with_name("capture.bin").read_bytes()
        assert len(marker) == len(empty) + 64
        examine(source.read_bytes(), marker)
        examine(source.read_bytes(), marker[:-1], "attempt marker differs")
    print("Prepared capture and marker verified; replay preserved; damaged and uncertain pairs refused.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        check(Path(sys.argv[1]), json.loads(Path(sys.argv[2]).read_text()), Path(sys.argv[3]), Path(directory))

#!/usr/bin/env python3
"""Check private restore evidence without contacting the source or the target."""

import argparse
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import tempfile
from contextlib import ExitStack
from pathlib import Path, PureWindowsPath
from uuid import UUID


class PreflightError(Exception):
    pass


def require(condition, message):
    if not condition:
        raise PreflightError(message)


def canonical_uuid(value):
    return str(UUID(value)) == value and UUID(value).int != 0


def unique_members(pairs):
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError("duplicate inventory member")
    return result


def digest(path):
    with path.open("rb") as data:
        return hashlib.file_digest(data, "sha256").hexdigest()


def copy_retained(source, copy):
    # Walk from the root or cwd using pinned directory descriptors. Neither
    # a preliminary stat nor a later path-based reopen is safe on a link.
    with ExitStack() as stack:
        parent = None
        for part in source.parts[:-1]:
            parent = os.open(part, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=parent)
            stack.callback(os.close, parent)
        flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_NOCTTY
        fd = os.open(source.name, flags, dir_fd=parent)
        stack.callback(os.close, fd)
        info = os.fstat(fd)
        require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1,
                "retained journal and ledger must be single-link regular files")
        with os.fdopen(fd, "rb", closefd=False) as data, copy.open("wb") as output:
            shutil.copyfileobj(data, output)


def records(lines, job):
    pending = False
    for line in lines:
        # The agent reader ignores a torn tail; absence cannot be inferred from one.
        require(line.endswith(b"\n"), "retained journal has an incomplete record")
        record = json.loads(line, object_pairs_hook=unique_members)
        event = record["event"]
        if event == "started":
            require(str(UUID(record["job_id"])) != job, "retained journal witnesses a possible handoff")
        elif event == "claim_key":
            pending = True
        elif event in ("empty_claim", "acknowledged"):
            pending = False
        yield record
    require(not pending, "retained journal has an unresolved claim or receipt")


def verify_range(ledger, pair_id, start, finish):
    # managed/ledger.rs: Pair::tag hashes a compact JSON tuple. Only a
    # capture_ledger destination stores payload bytes after its attempt tag.
    outcome = finish["outcome"]
    require(outcome["status"] == "submitted", "prepared handoff has no confirmed submission")
    payload = start["payload"]
    offset = ledger.tell()
    size = payload["bytes"]
    require(canonical_uuid(start["job_id"]) and canonical_uuid(start["attempt_id"])
            and 0 < size <= 64 << 20, "invalid prepared attempt identity or size")
    identity = [pair_id, offset, start["job_id"], start["attempt_id"],
                payload["format"], size, payload["sha256"]]
    tag = hashlib.sha256(json.dumps(identity, separators=(",", ":")).encode()).hexdigest()
    require(ledger.read(64) == tag.encode(), "prepared ledger attempt marker differs")
    destination = start["destination"]["type"]
    evidence = outcome["evidence"]
    if destination == "capture_ledger":
        require(evidence == {"kind": "capture_ledger", "ledger_id": pair_id, "offset": offset},
                "prepared capture refers to a different range")
        data = ledger.read(size)
        require(len(data) == size and hashlib.sha256(data).hexdigest() == payload["sha256"],
                "prepared capture payload differs")
    else:
        expected = {
            "windows_raw": "queue_accepted", "windows_driver": "queue_accepted",
            "cups_raw": "queue_accepted", "cups_driver": "queue_accepted",
            "raw_tcp": "local_stream", "usb_device": "local_stream",
        }
        require(evidence["kind"] == expected.get(destination), "unexpected prepared destination evidence")
    require(finish["ledger_end"] == ledger.tell(), "prepared ledger end differs")


def verify_prepared(pair, gateway, source, copy, entries, seen_pairs):
    pair_id = pair["id"]
    require(canonical_uuid(pair_id) and pair_id == gateway["ledgerId"] and pair_id not in seen_pairs,
            "wrong or repeated prepared ledger identity")
    seen_pairs.add(pair_id)
    # Never dereference or rebind the original host's path, including UNC paths.
    require(Path(pair["ledger"]).is_absolute() or PureWindowsPath(pair["ledger"]).is_absolute(),
            "invalid prepared ledger path")
    copy_retained(source.with_suffix(".ledger"), copy)
    require(digest(copy) == gateway["ledgerSha256"], "retained ledger digest differs")
    with copy.open("rb") as ledger:
        header = b"VellumCapture\0\x01" + UUID(pair_id).bytes
        require(ledger.read(len(header)) == header, "prepared ledger header does not match the journal")
        start = None
        for record in entries:
            event = record["event"]
            if event == "started":
                start = record
            elif event == "finished":
                require(start and start["job_id"] == record["job_id"], "unmatched prepared attempt")
                verify_range(ledger, pair_id, start, record)
                start = None
            else:
                require(event in ("claim_key", "empty_claim", "acknowledged"),
                        "unsupported prepared history; keep the hold")
        require(start is None and not ledger.read(1), "prepared ledger has uncommitted bytes")


def verify_journal(agent, source, copy, gateway, job, seen_pairs):
    copy_retained(source, copy)
    require(digest(copy) == gateway["sha256"], "retained journal digest differs from the reviewed inventory")
    with copy.open("rb") as lines:
        header_line = next(lines, b"")
        require(header_line.endswith(b"\n"), "retained journal has an incomplete header")
        header = json.loads(header_line, object_pairs_hook=unique_members)
        pair = header.get("prepared")
        ordinary = header.get("version") == 1 and pair is None
        require(ordinary or (header.get("version") == 2 and isinstance(pair, dict)),
                "invalid journal version or missing prepared pair")
        if ordinary:
            require("ledgerId" not in gateway and "ledgerSha256" not in gateway,
                    "ordinary journal cannot cover a prepared ledger")
        require(header.get("scope") == {
            "mode": "agent", "endpoint": gateway["endpoint"], "agent_id": gateway["id"],
        }, "journal scope does not match the reviewed gateway")
        checked = subprocess.run(
            [agent, "agent", "status", "--journal", copy],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=60, check=False,
        )
        require(checked.returncode == 0, "the normal agent cannot read a retained journal")
        entries = records(lines, job)
        if ordinary:
            for _ in entries:
                pass
        else:
            verify_prepared(pair, gateway, source, copy.with_suffix(".ledger"), entries, seen_pairs)


def preflight(args):
    evidence = json.loads(args.evidence.read_text(), object_pairs_hook=unique_members)
    target = {field: evidence[field] for field in (
        "instance", "restoredHost", "sourceEpoch", "closedEpoch", "job", "payloadSha256", "payloadBytes",
    )}
    require(all(canonical_uuid(target[key]) for key in ("instance", "sourceEpoch", "closedEpoch", "job"))
            and target["closedEpoch"] != target["sourceEpoch"], "invalid exact restore target or job")
    require(re.fullmatch(r"[a-z0-9-]+\.postgres\.database\.azure\.com", target["restoredHost"]),
            "invalid restored database hostname")
    require(evidence["sourceFenced"] is True and evidence["completeJournalCoverage"] is True,
            "independent fenced-source and complete journal coverage review is required")
    require(type(target["payloadBytes"]) is int and target["payloadBytes"] > 0
            and args.payload.stat().st_size == target["payloadBytes"]
            and digest(args.payload) == target["payloadSha256"], "restored payload differs from the target DB reference")

    gateways = evidence["gateways"]
    require(isinstance(gateways, list) and gateways, "missing reviewed gateway inventory")
    seen = set()
    seen_pairs = set()
    with tempfile.TemporaryDirectory(prefix="vellum-restore-") as tmp:
        for gateway in gateways:
            name = gateway["id"]
            require(re.fullmatch(r"[A-Za-z0-9_.-]{1,64}", name) and name not in seen,
                    "invalid or repeated gateway in reviewed inventory")
            seen.add(name)
            verify_journal(args.agent, args.journals / f"{name}.jsonl",
                           Path(tmp) / "journal.jsonl", gateway, target["job"], seen_pairs)

    bound = target | {"gateways": sorted(gateways, key=lambda gateway: gateway["id"])}
    ref = hashlib.sha256(json.dumps(bound, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
    return target | {"disposition": "reviewed_no_handoff_candidate", "journalRef": f"preflight/{ref}"}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--agent", type=Path, required=True, help="path to the trusted Vellum executable")
    parser.add_argument("--evidence", type=Path, required=True, help="private target and gateway inventory JSON")
    parser.add_argument("--journals", type=Path, required=True, help="retained ID.jsonl and prepared ID.ledger files")
    parser.add_argument("--payload", type=Path, required=True, help="private copy from the restored Blob target")
    args = parser.parse_args()
    args.agent = args.agent.resolve()
    try:
        print(json.dumps(preflight(args), separators=(",", ":")))
    except PreflightError as error:
        parser.exit(1, f"Keep the restore hold: {error}\n")
    except (OSError, subprocess.SubprocessError, KeyError, TypeError, ValueError, AttributeError):
        parser.exit(1, "Keep the restore hold: missing, unreadable or malformed private evidence.\n")


if __name__ == "__main__":
    main()

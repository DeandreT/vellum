#!/usr/bin/env python3
"""Check private restore evidence without contacting the source or the target."""

import argparse
import hashlib
import json
import re
import shutil
import subprocess
import tempfile
from pathlib import Path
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


def verify_journal(agent, source, copy, gateway, job):
    shutil.copyfile(source, copy)
    require(digest(copy) == gateway["sha256"], "retained journal digest differs from the reviewed inventory")
    with copy.open("rb") as lines:
        header_line = next(lines, b"")
        require(header_line.endswith(b"\n"), "retained journal has an incomplete header")
        header = json.loads(header_line)
        # A prepared journal needs independent paired-ledger qualification.
        require(header.get("version") == 1 and header.get("prepared") is None,
                "only ordinary v1 gateway journals can support clearance here")
        require(header.get("scope") == {
            "mode": "agent", "endpoint": gateway["endpoint"], "agent_id": gateway["id"],
        }, "journal scope does not match the reviewed gateway")
        checked = subprocess.run(
            [agent, "agent", "status", "--journal", copy],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=60, check=False,
        )
        require(checked.returncode == 0, "the normal agent cannot read a retained journal")
        pending = False
        for line in lines:
            # The agent reader ignores a torn tail; absence cannot be inferred from one.
            require(line.endswith(b"\n"), "retained journal has an incomplete record")
            record = json.loads(line)
            event = record["event"]
            if event == "started":
                require(str(UUID(record["job_id"])) != job, "retained journal witnesses a possible handoff")
            elif event == "claim_key":
                pending = True
            elif event in ("empty_claim", "acknowledged"):
                pending = False
        require(not pending, "retained journal has an unresolved claim or receipt")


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
    with tempfile.TemporaryDirectory(prefix="vellum-restore-") as tmp:
        for gateway in gateways:
            name = gateway["id"]
            require(re.fullmatch(r"[A-Za-z0-9_.-]{1,64}", name) and name not in seen,
                    "invalid or repeated gateway in reviewed inventory")
            seen.add(name)
            verify_journal(args.agent, args.journals / f"{name}.jsonl",
                           Path(tmp) / "journal.jsonl", gateway, target["job"])

    bound = target | {"gateways": sorted(gateways, key=lambda gateway: gateway["id"])}
    ref = hashlib.sha256(json.dumps(bound, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
    return target | {"disposition": "reviewed_no_handoff_candidate", "journalRef": f"preflight/{ref}"}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--agent", type=Path, required=True, help="path to the trusted Vellum executable")
    parser.add_argument("--evidence", type=Path, required=True, help="private target and gateway inventory JSON")
    parser.add_argument("--journals", type=Path, required=True, help="directory of independently retained ID.jsonl files")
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

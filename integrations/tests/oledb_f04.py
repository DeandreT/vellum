#!/usr/bin/env python3
"""Opt-in packaged MSOLEDBSQL19 station check or a separate SQLite rehearsal."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import uuid

from wms_contract import FIXTURE, LOOKUP_MAPPING, TOKEN, JobsFixture


VIEW = FIXTURE / "oledb-f04.sql"
MAPPING = json.loads(LOOKUP_MAPPING.read_bytes())
SOURCE = uuid.UUID(MAPPING["source_id"])
FIRST = "CARTON-0042"
SECOND = "CARTÓN-0049"


def require(condition, detail):
    if not condition:
        raise AssertionError(detail)


def package(directory):
    files = [directory / name for name in ("vellum-integrations.exe", "Vellum.OleDbBridge.exe")]
    for path in files:
        require(path.is_file() and not path.is_symlink(), f"missing packaged peer: {path.name}")
    return files


def expected(item):
    values = {
        "item_id": "000042", "title": "Café 📦", "gtin": "00012345600012",
        "active": True, "sscc": "000123456789012343", "lot": "L0042",
        "units": 2, "weight_grams": 250, "order": "WO-0107",
        "station": "CAPTURE-1", "due": "2026-02-03",
    }
    if item == SECOND:
        values.update(sscc="000123456789012411", lot="L0049", units=1,
                      weight_grams=125, order="WO-0115")
    route = {name: MAPPING[name] for name in ("revision_id", "site_id", "printer_id")}
    return {**route, "data": {
        name: {"type": MAPPING["fields"][name]["kind"], "value": value}
        for name, value in values.items()
    }}


def portable_query(work):
    # Keep the same joins and quantities. SQLite lacks SQL Server's Unicode
    # literal prefix, BIT and DATE; use the supported text bindings here.
    sql = VIEW.read_text(encoding="utf-8").replace("N'", "'")
    sql = sql.replace("CAST(1 AS bit)", "'true'").replace("CAST('2026-02-03' AS date)", "'2026-02-03'")
    database = work / "empty.sqlite"
    database.touch()
    query = work / "lookup.sql"
    query.write_text(sql + "\nWHERE (:column = 'carton_id' AND c.carton_id = :key)"
                     " OR (:column = 'shift_id' AND c.shift_id = :key)", encoding="utf-8")
    return query, database


def exercise(binary, work, jobs, native):
    env = {k: v for k, v in os.environ.items()
           if not k.upper().startswith("VELLUM_") and not k.upper().endswith("_PROXY")}
    env.update(VELLUM_URL=f"http://127.0.0.1:{jobs.server_port}", VELLUM_TOKEN=TOKEN)
    if not native:
        query, database = portable_query(work)

    def lookup(key, code, column="carton_id", *, refusal=None, mapping=LOOKUP_MAPPING,
               view="f04.carton_lookup"):
        if native or refusal:
            args = ["submit-oledb", "--server", "tcp:localhost,1433", "--catalog", "VellumF04",
                    "--view", view, "--key-column", column, "--key", key]
        else:
            args = ["submit-sqlite", "--query", query, "--param", f"column={column}",
                    "--param", f"key={key}", database]
        result = subprocess.run([binary, *args, "--mapping", mapping], env=env,
                                capture_output=True, timeout=65, check=False)
        require(result.returncode == code, (key, result.returncode, result.stderr))
        if refusal:
            require(not result.stdout and refusal.encode() in result.stderr, result.stderr)
            return
        rows = [json.loads(line) for line in result.stdout.splitlines()]
        require([row["row"] for row in rows] == list(range(1, len(rows) + 1)), rows)
        for row in rows:
            require(row["source_id"] == str(SOURCE) and row["requested_copies"] == 1
                    and row["idempotency_key"] == str(uuid.uuid5(SOURCE, row["item_id"])), row)
        return rows

    def submitted(row, item, replayed):
        key = uuid.uuid5(SOURCE, item)
        posted, job = jobs.jobs[key]
        require(row["item_id"] == item and row["status"] == "submitted"
                and row["replayed"] is replayed and row["job_id"] == job, row)
        require(json.dumps(posted, sort_keys=True) == json.dumps(expected(item), sort_keys=True), posted)
        require(jobs.requests[-1][0] == key, jobs.requests)

    lookup(FIRST, 1, view="f04.invalid.name", refusal="expected an unquoted")
    if native:
        lookup("CARTON-absent", 1, refusal="lookup returned no rows")
        wrong = json.loads(LOOKUP_MAPPING.read_bytes())
        wrong["fields"]["due"]["kind"] = "text"
        path = work / "date-as-text.json"
        path.write_text(json.dumps(wrong), encoding="utf-8")
        date, = lookup(FIRST, 2, mapping=path)
        require(date["status"] == "invalid_record" and "due" in date["error"], date)
        duplicates = lookup("CARTON-0048", 2)
        require(len(duplicates) == 2 and all(
            row["item_id"] == "CARTON-0048" and row["status"] == "invalid_record"
            and "duplicate item" in row["error"] for row in duplicates), duplicates)
    else:
        lookup(FIRST, 1, refusal="requires native Windows")
    require(not jobs.requests, jobs.requests)

    first, = lookup(FIRST, 0)
    submitted(first, FIRST, False)
    again, = lookup(FIRST, 0)
    submitted(again, FIRST, True)
    require(first["job_id"] == again["job_id"] and jobs.requests[0] == jobs.requests[1], again)

    rows = lookup("SHIFT-42", 2, "shift_id")
    mixed = {row["item_id"]: row for row in rows}
    require(len(rows) == 4 and set(mixed) == {SECOND, "CARTON-0043", "CARTON-0045", "CARTON-0046"}, rows)
    for item, field in [("CARTON-0043", "active"), ("CARTON-0045", "units"), ("CARTON-0046", "units")]:
        row = mixed[item]
        require(row["status"] == "invalid_record" and field in row["error"], row)
    submitted(mixed[SECOND], SECOND, False)
    replay, = lookup(SECOND, 0)
    submitted(replay, SECOND, True)
    require(len(jobs.jobs) == 2 and len(jobs.requests) == 4
            and jobs.requests[2] == jobs.requests[3] and replay["job_id"] == mixed[SECOND]["job_id"],
            jobs.requests)
    print(json.dumps([first, again, *rows, replay]))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--windows-package", type=Path, help="authorized local F04 station; extracted bin directory")
    mode.add_argument("--linux-rehearsal", type=Path, help="Linux integration CLI; no provider proof")
    args = parser.parse_args()
    if args.windows_package:
        if os.name != "nt":
            parser.error("packaged provider check requires native Windows")
        binary, bridge = package(args.windows_package.resolve(strict=True))
        for path in (binary, bridge, VIEW, LOOKUP_MAPPING):
            print(path.name, hashlib.sha256(path.read_bytes()).hexdigest())
    else:
        if os.name == "nt":
            parser.error("use the packaged station mode on Windows")
        binary = args.linux_rehearsal.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="vellum-f04-") as folder, JobsFixture() as fixture:
        worker = threading.Thread(target=fixture.serve_forever, args=(0.05,), daemon=True)
        worker.start()
        try:
            exercise(binary, Path(folder), fixture, bool(args.windows_package))
        finally:
            fixture.shutdown()
            worker.join(timeout=5)
    print("Packaged MSOLEDBSQL19 F04 passed" if args.windows_package else
          "SQLite rehearsal passed; native MSOLEDBSQL19 outstanding")

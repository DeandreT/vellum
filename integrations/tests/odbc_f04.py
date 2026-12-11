#!/usr/bin/env python3
"""F04 against the production binary, real unixODBC, and a private PostgreSQL."""

import argparse
import copy
import getpass
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import uuid

from wms_contract import FIXTURE, LOOKUP_MAPPING, TOKEN, JobsFixture


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def run(*args, env=None, stdin=None, code=0, timeout=30):
    result = subprocess.run(
        [str(arg) for arg in args], env=env, input=stdin, text=True,
        capture_output=True, timeout=timeout, check=False,
    )
    require(result.returncode == code, f"{args[0]} exit {result.returncode}: {result.stderr}\n{result.stdout}")
    return result


def exercise(binary, driver, work):
    data = work / "pg"
    socket = work / "socket"
    socket.mkdir(mode=0o700)
    run("initdb", "-D", data, "-U", "vellum_setup", "--no-locale",
        "--encoding=UTF8", "--auth-local=peer", "--auth-host=reject", "--no-sync",
        "--wal-segsize=1", timeout=120)
    # Offline cluster bootstrap. The running fixture exposes only the
    # read-only actor to the current OS user over this private Unix socket.
    sql = (FIXTURE / "odbc-f04-postgresql.sql").read_text()
    bootstrap = run("postgres", "--single", "-j", "-D", data, "postgres",
                    stdin=sql.replace(";\n", ";\n\n") + "\n\n")
    require("ERROR:" not in bootstrap.stderr, bootstrap.stderr)
    (data / "pg_hba.conf").write_text("local postgres vellum_reader peer map=f04\n")
    (data / "pg_ident.conf").write_text(f"f04 {getpass.getuser()} vellum_reader\n")
    with (data / "postgresql.conf").open("a") as config:
        config.write(f"\nlisten_addresses = ''\nunix_socket_directories = '{socket}'\n")
        config.write("unix_socket_permissions = 0700\nstatement_timeout = '5s'\n")
        config.write("min_wal_size = '2MB'\nmax_wal_size = '32MB'\n")

    (work / "odbcinst.ini").write_text(
        f"[PostgreSQL Unicode F04]\nDriver={driver}\n"
        f"[Broken F04]\nDriver={work / 'missing-driver.so'}\n"
    )
    dsn = (
        f"Servername={socket}\nPort=5432\nDatabase=postgres\nUsername=vellum_reader\n"
        "ReadOnly=1\nBoolsAsChar=0\nSSLmode=disable\n"
    )
    ini = work / "odbc.ini"
    ini.write_text(
        f"[VellumF04]\nDriver=PostgreSQL Unicode F04\n{dsn}\n"
        f"[VellumBackupF04]\nDriver=PostgreSQL Unicode F04\n{dsn}\n"
        f"[WritableF04]\nDriver=PostgreSQL Unicode F04\n{dsn.replace('ReadOnly=1', 'ReadOnly=0')}\n"
        f"[BrokenF04]\nDriver=Broken F04\n{dsn}"
    )
    env = {
        **{name: value for name, value in os.environ.items() if not name.startswith("PG")},
        "LC_ALL": "C.UTF-8", "ODBCSYSINI": str(work),
        "ODBCINI": str(ini), "ODBCINSTINI": "odbcinst.ini",
        "PGHOST": str(socket), "PGDATABASE": "postgres", "PGPORT": "5432",
        "PGUSER": "vellum_reader", "PGOPTIONS": "",
        "VELLUM_TOKEN": TOKEN,
    }
    fixture = JobsFixture()
    worker = threading.Thread(target=fixture.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
    worker.start()
    env["VELLUM_URL"] = f"http://127.0.0.1:{fixture.server_port}"
    mapping = json.loads(LOOKUP_MAPPING.read_text())
    mapping["fields"]["source_read_only"] = {"column": "source_read_only", "kind": "boolean"}
    mapping_path = work / "mapping.json"
    mapping_path.write_text(json.dumps(mapping))

    def control(action):
        args = ["pg_ctl", "-w", "-D", data, action, "-m", "fast"] if action == "stop" else [
            "pg_ctl", "-w", "-D", data, action, "-l", work / "pg.log",
        ]
        run(*args)

    def lookup(key, *, view="f04.carton_lookup", column="carton_id", dsn_name="VellumF04", code=0, message=None):
        result = run(
            binary, "submit-odbc", "--mapping", mapping_path, "--view", view,
            "--key-column", column, "--key", key, "--dsn", dsn_name, env=env, code=code,
        )
        if message is not None:
            require(message in result.stderr, result.stderr)
        return [json.loads(line) for line in result.stdout.splitlines()]

    started = False
    try:
        control("start")
        started = True
        print(run("odbcinst", "-j", env=env).stdout.splitlines()[0])
        print(run("psql", "-XAtwc", "SELECT version()", env=env).stdout.strip())
        def committed():
            return run("psql", "-XAtwc",
                       "SELECT to_jsonb(source) FROM f04.carton_lookup AS source ORDER BY carton_id, order_id",
                       env=env).stdout

        before = committed()
        require(run("psql", "-XAtwc", "SHOW transaction_read_only", env=env).stdout.strip() == "on",
                "fixture reader must default to read-only transactions")
        # Even asking PostgreSQL to switch modes cannot grant table writes.
        write = run("psql", "-XAtwc", "SET default_transaction_read_only = off", "-c", "DELETE FROM f04.wms_carton",
                    env=env, code=1)
        require("permission denied" in write.stderr, write.stderr)

        first, = lookup("CARTON-0042")
        key = uuid.uuid5(uuid.UUID(mapping["source_id"]), "CARTON-0042")
        require(first["idempotency_key"] == str(key), first)
        require(first["status"] == "submitted" and not first["replayed"], first)
        require(first["requested_copies"] == 1 and first["row"] == 1, first)
        posted, job = fixture.jobs[key]
        expected = {
            "active": True, "due": "2026-02-03", "gtin": "00012345600012",
            "item_id": "000042", "lot": "L0042", "order": "WO-0107",
            "source_read_only": True, "sscc": "000123456789012343", "station": "CAPTURE-1",
            "title": "Café 📦", "units": 2, "weight_grams": 250,
        }
        require(posted["data"] == {
            name: {"type": mapping["fields"][name]["kind"], "value": value}
            for name, value in expected.items()
        }, posted)
        require(posted["site_id"] == mapping["site_id"] and posted["revision_id"] == mapping["revision_id"]
                and posted["printer_id"] == mapping["printer_id"], posted)

        iso, = lookup("CARTON-0042", view="f04.iso_date")
        require(iso["replayed"] and iso["job_id"] == job, iso)
        wrong_kind = copy.deepcopy(mapping)
        wrong_kind["fields"]["due"]["kind"] = "text"
        mapping_path.write_text(json.dumps(wrong_kind))
        date_as_text, = lookup("CARTON-0042", code=2)
        require(date_as_text["status"] == "invalid_record" and "due" in date_as_text["error"], date_as_text)
        iso_as_text, = lookup("CARTON-0042", view="f04.iso_date", code=2)
        require(iso_as_text["status"] == "rejected" and iso_as_text["http_status"] == 409, iso_as_text)
        require(json.loads(fixture.requests[-1][1])["data"]["due"] == {"type": "text", "value": "2026-02-03"},
                "ISO character data did not stay text")
        wrong_kind = {**mapping, "item_key_column": "due"}
        mapping_path.write_text(json.dumps(wrong_kind))
        date_as_key, = lookup("CARTON-0042", code=2)
        require(date_as_key["status"] == "invalid_record" and date_as_key["item_id"] is None
                and date_as_key["idempotency_key"] is None, date_as_key)
        mapping_path.write_text(json.dumps(mapping))

        for item, view in [
            ("CARTON-0043", "f04.carton_lookup"), ("CARTON-0044", "f04.invalid_date"),
            ("CARTON-0045", "f04.carton_lookup"), ("CARTON-0046", "f04.carton_lookup"),
            ("CARTON-0047", "f04.carton_lookup"),
        ]:
            row, = lookup(item, view=view, code=2)
            require(row["status"] == "invalid_record" and row["item_id"] == item, row)
        duplicate = lookup("CARTON-0048", code=2)
        require(len(duplicate) == 2 and all(
            row["status"] == "invalid_record" and "duplicate item" in row["error"] for row in duplicate
        ), duplicate)
        require(not lookup("CARTON-0042", view="f04.missing_columns", code=1, message="has no column"),
                "metadata failure emitted rows")
        require(not lookup("CARTON-0042' OR '1'='1", code=1, message="lookup returned no rows"),
                "parameter expanded as SQL")
        require(not lookup("CARTON-0042", view="f04.carton_lookup; DELETE", code=1, message="expected an unquoted"),
                "disallowed shape emitted rows")
        mixed = {
            row["item_id"]: row for row in lookup("SHIFT-42", view="f04.shift_lookup", column="shift_id", code=2)
        }
        require(set(mixed) == {"CARTÓN-0049", "CARTON-0043"}, mixed)
        require(mixed["CARTÓN-0049"]["status"] == "submitted" and not mixed["CARTÓN-0049"]["replayed"], mixed)
        require(mixed["CARTON-0043"]["status"] == "invalid_record", mixed)
        unicode, = lookup("CARTÓN-0049")
        require(unicode["item_id"] == "CARTÓN-0049" and unicode["replayed"], unicode)
        long, = lookup("CARTON-0050", view="f04.long_title")
        long_job, _ = fixture.jobs[uuid.UUID(long["idempotency_key"])]
        require(long_job["data"]["title"]["value"] == "a" * 40960, "40 KiB ASCII title did not round-trip")
        oversized, = lookup("CARTON-0051", view="f04.long_title", code=2)
        require(oversized["status"] == "invalid_record" and oversized["item_id"] == "CARTON-0051", oversized)

        jobs = copy.deepcopy(fixture.jobs)
        requests_count = len(fixture.requests)
        require(requests_count == 6, f"unexpected jobs request count: {requests_count}")
        require(not lookup("CARTON-0042", dsn_name="BrokenF04", code=1, message="ODBC could not connect"),
                "failed driver emitted rows")
        require(not lookup("CARTON-0042", dsn_name="WritableF04", code=1, message="not configured read-only"),
                "writable DSN emitted rows")
        control("stop")
        started = False
        require(not lookup("CARTON-0042", code=1, message="ODBC could not connect"),
                "unavailable database emitted rows")
        require(fixture.jobs == jobs and len(fixture.requests) == requests_count,
                "failed driver or connection changed the jobs ledger")
        control("start")
        started = True
        require(committed() == before, "committed PostgreSQL source changed")
        mapping["mapping_version"] += 1
        mapping_path.write_text(json.dumps(mapping))
        replay, = lookup("CARTON-0042", dsn_name="VellumBackupF04")
        require(replay["replayed"] and replay["job_id"] == job and replay["idempotency_key"] == str(key), replay)
        require(first["job_id"] == job and fixture.jobs == jobs, fixture.jobs)
        print("F04 ODBC lookup, denied inputs, driver/connect failure, and stable replay passed")
    finally:
        try:
            if started:
                control("stop")
        finally:
            fixture.shutdown()
            fixture.server_close()
            worker.join(timeout=5)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--driver", type=Path, required=True, help="authorized PostgreSQL Unicode ODBC shared library")
    parser.add_argument("--scratch", type=Path, required=True, help="task-owned parent directory for short-lived fixture")
    arguments = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="f04-", dir=arguments.scratch) as folder:
        exercise(arguments.binary.resolve(strict=True), arguments.driver.resolve(strict=True), Path(folder))

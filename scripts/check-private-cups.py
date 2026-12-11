#!/usr/bin/env python3
"""Qualify Vellum against a disposable, unprivileged CUPS 2.4 daemon."""

import argparse
import getpass
import grp
import hashlib
import json
import os
from pathlib import Path
import pwd
import socket
import subprocess
import tempfile
import time


REPO = Path(__file__).resolve().parents[1]
CARTON_HASH = "c1a4c094c537d80ac46ba6624a174f3c8d501fe665a63eafcd2ea8a6411f7ed2"


def command(env, *args, ok=True):
    result = subprocess.run(args, env=env, capture_output=True, text=True, timeout=35)
    if (result.returncode == 0) != ok:
        raise RuntimeError(f"{args}: {result.returncode}\n{result.stdout}\n{result.stderr}")
    return result


def listener():
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    sock.settimeout(10)
    return sock


def capture(sock):
    connection, _ = sock.accept()
    with connection, connection.makefile("rb") as stream:
        connection.settimeout(10)
        data = stream.read(2 * 1024 * 1024 + 1)
    assert 0 < len(data) <= 2 * 1024 * 1024, len(data)
    return data


def empty(sock):
    old = sock.gettimeout()
    sock.settimeout(0.2)
    try:
        connection, _ = sock.accept()
    except TimeoutError:
        return
    finally:
        sock.settimeout(old)
    connection.close()
    raise AssertionError("an unexpected job reached the disposable backend")


def await_daemon(daemon, port):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        if daemon.poll() is not None:
            raise RuntimeError(f"private cupsd exited: {daemon.returncode}")
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                return
        except ConnectionRefusedError:
            time.sleep(0.05)
    raise TimeoutError("private cupsd did not start")


def configure(root, port, env):
    user = pwd.getpwuid(os.getuid()).pw_name
    group = grp.getgrgid(os.getgid()).gr_name
    for name in ("spool", "tmp", "cache", "state", "keys", "home", "config"):
        (root / name).mkdir()
    cert = root / "keys/localhost.crt"
    key = root / "keys/localhost.key"
    command(
        env, "openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
        "-days", "1", "-subj", "/CN=localhost", "-addext",
        "subjectAltName=DNS:localhost", "-keyout", key, "-out", cert,
    )
    (root / "cups-files.conf").write_text(
        f"""User {user}
Group {group}
ServerRoot {root}
StateDir {root}/state
CacheDir {root}/cache
RequestRoot {root}/spool
TempDir {root}/tmp
ServerKeychain {root}/keys
ErrorLog {root}/error_log
AccessLog {root}/access_log
PageLog {root}/page_log
"""
    )
    (root / "cupsd.conf").write_text(
        f"""Listen 127.0.0.1:{port}
Listen {root}/s
ServerName localhost
Browsing Off
WebInterface No
DefaultEncryption Never
LogLevel debug
PreserveJobHistory Yes
PreserveJobFiles Yes
<Location />
  Order allow,deny
  Allow from localhost
</Location>
<Policy default>
  <Limit All>
    Order allow,deny
    Allow from localhost
  </Limit>
</Policy>
<Policy no-cancel>
  <Limit Cancel-Job>
    AuthType Basic
    Require user fixture-cancel-operator
    Order allow,deny
    Allow from localhost
  </Limit>
  <Limit All>
    Order allow,deny
    Allow from localhost
  </Limit>
</Policy>
"""
    )
    return cert, key


def exercise(binary, root, port, sink, env, cert):
    srv = f"127.0.0.1:{port}"
    secured = f"localhost:{port}"
    backend = f"socket://127.0.0.1:{sink.getsockname()[1]}"
    user = getpass.getuser()
    assert user == pwd.getpwuid(os.getuid()).pw_name

    def admin(*args):
        return command(env, "lpadmin", "-h", srv, *args)

    admin("-p", "capture", "-v", backend, "-m", "raw", "-E", "-u", f"allow:{user}")
    admin("-p", "closed", "-v", backend, "-m", "raw", "-E", "-u", f"deny:{user}")
    admin("-p", "held", "-v", backend, "-m", "raw", "-E", "-o", "printer-op-policy=no-cancel")
    command(env, "cupsdisable", "-h", srv, "held")

    def cups(queue, server, tls=False, fmt="zpl"):
        return {"format": fmt, "destination": {
            "type": "cups_raw" if fmt == "zpl" else "cups_driver",
            "server": server, "queue": queue, "tls": tls,
        }}

    with listener() as tcp:
        routes = {
            "ipp": cups("capture", srv),
            "socket": cups("capture", str(root / "s")),
            "ipps": cups("capture", secured, True),
            "pdf": cups("capture", secured, True, "pdf"),
            "closed": cups("closed", secured, True),
            "held": cups("held", secured, True),
            "tcp": {"format": "zpl", "destination": {
                "type": "raw_tcp", "address": f"127.0.0.1:{tcp.getsockname()[1]}",
            }},
        }
        routes_path = root / "routes.json"
        routes_path.write_text(json.dumps(routes))
        journal = root / "jobs.jsonl"
        receipts = root / "receipts"
        receipts.mkdir()
        trusted = dict(env, CURL_CA_BUNDLE=str(cert))

        def vellum(name, *args, ok=True, client=trusted):
            result = command(client, binary, *args, ok=ok)
            (receipts / f"{name}.out").write_text(result.stdout)
            (receipts / f"{name}.err").write_text(result.stderr)
            return json.loads(result.stdout) if result.stdout else None

        src = [REPO / "examples/carton-4x6.vellum", "--data", REPO / "examples/carton-data.json"]

        def print_job(name, route, job=None, *, ok=True, client=trusted):
            fmt = routes[route]["format"]
            return vellum(
                name, "print", *src, "--format", fmt, "--route", route, "--routes",
                routes_path, "--journal", journal, "--job-id", job or name, ok=ok, client=client,
            )

        def queue(name, action, route, *, ok=True, client=trusted):
            return vellum(
                name, "queue", action, "--route", route, "--routes", routes_path, ok=ok, client=client,
            )

        def inspect(name, action, job, *, ok=True):
            return vellum(name, "queue", action, "--journal", journal, "--job-id", job, ok=ok)

        def receive(name, route):
            receipt = print_job(name, route)
            evidence = receipt["outcome"]["evidence"]
            assert evidence["kind"] == "queue_accepted", receipt
            data = capture(sink)
            (root / f"{name}.bytes").write_bytes(data)
            assert receipt["payload"]["bytes"] == len(data), receipt
            assert receipt["payload"]["sha256"] == hashlib.sha256(data).hexdigest(), receipt
            status = inspect(f"{name}-job", "job", name)
            assert status["spool_id"] == evidence["spool_id"], status
            assert status["attributes"]["job-name"] == f"{name} [vellum {evidence['submission_id']}]"
            return data

        discover = vellum("discover", "queue", "discover", "--server", secured, "--tls")
        assert {item["printer-name"] for item in discover} == {"capture", "held"}, discover
        print_status = queue("socket-status", "status", "socket")["attributes"]
        assert print_status["printer-is-accepting-jobs"] is True
        assert print_status["printer-state"] == 3
        assert "application/vnd.cups-raw" in print_status["document-format-supported"]
        assert queue("ipps-status", "status", "ipps")["attributes"]["uri-security-supported"] == "tls"
        queue("validate", "validate", "ipps")
        queue("validate-pdf", "validate", "pdf")
        assert queue("untrusted", "status", "ipps", ok=False, client=env) is None
        assert "certificate" in (receipts / "untrusted.err").read_text().lower()
        # CUPS Validate-Job can accept the format even if Print-Job later denies access.
        queue("closed-ticket", "validate", "closed")

        ipp = receive("carton-ipp", "ipp")
        assert len(ipp) == 544 and hashlib.sha256(ipp).hexdigest() == CARTON_HASH
        assert receive("carton-ipps", "ipps") == ipp
        assert receive("carton-pdf", "pdf").startswith(b"%PDF-")

        denied = print_job("denied-print", "closed", ok=False)
        assert denied["outcome"]["status"] == "uncertain", denied
        assert "IPP status" in denied["outcome"]["detail"], denied
        assert print_job("denied-replay", "closed", "denied-print", ok=False) == denied
        empty(sink)

        untrusted = print_job("untrusted-print", "ipps", ok=False, client=env)
        assert "certificate" in untrusted["outcome"]["detail"].lower(), untrusted
        assert print_job("untrusted-replay", "ipps", "untrusted-print", ok=False) == untrusted
        empty(sink)

        held = print_job("held-print", "held")
        assert queue("held-status", "status", "held")["attributes"]["printer-state"] == 5
        pending = inspect("held-job", "job", "held-print")
        assert pending["attributes"]["job-state"] in (3, 4, 6), pending
        inspect("cancel-denied", "cancel", "held-print", ok=False)
        assert "cancellation unconfirmed" in (receipts / "cancel-denied.err").read_text()
        admin("-p", "held", "-o", "printer-op-policy=default")
        records = [json.loads(line) for line in journal.read_text().splitlines()]
        accepted = next(record["outcome"]["evidence"] for record in records
                        if record["event"] == "finished" and record["job_id"] == "held-print")
        stale = root / "stale-job.jsonl"
        accepted["submission_id"] = "12345678-1234-4234-8234-123456789012"
        stale.write_text("".join(json.dumps(record) + "\n" for record in records))
        vellum("cancel-stale", "queue", "cancel", "--journal", stale,
               "--job-id", "held-print", ok=False)
        assert "does not match" in (receipts / "cancel-stale.err").read_text()
        del accepted["submission_id"]
        stale.write_text("".join(json.dumps(record) + "\n" for record in records))
        vellum("cancel-legacy", "queue", "cancel", "--journal", stale,
               "--job-id", "held-print", ok=False)
        assert "legacy queue record" in (receipts / "cancel-legacy.err").read_text()
        assert inspect("held-after-wrong-id", "job", "held-print") == pending
        canceled = inspect("cancel-accepted", "cancel", "held-print")
        assert canceled["spool_id"] == held["outcome"]["evidence"]["spool_id"]
        assert inspect("canceled-job", "job", "held-print")["attributes"]["job-state"] == 7
        empty(sink)

        failure = print_job("tcp-refused", "tcp", ok=False)
        assert failure["outcome"]["status"] == "not_submitted", failure
        tcp.listen()
        assert print_job("tcp-replay", "tcp", "tcp-refused", ok=False) == failure
        empty(tcp)
        stream = print_job("tcp-recovered", "tcp")
        assert stream["outcome"]["evidence"]["kind"] == "local_stream"
        assert capture(tcp) == ipp
        (root / "tcp-recovered.bytes").write_bytes(ipp)
        assert print_job("tcp-success-replay", "tcp", "tcp-recovered") == stream
        empty(tcp)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("vellum", type=Path)
    parser.add_argument("--cupsd", type=Path, default=Path("/usr/sbin/cupsd"))
    parser.add_argument("--scratch", type=Path, required=True, help="existing private fixture directory")
    args = parser.parse_args()
    if os.geteuid() == 0:
        parser.error("run the fixture as an unprivileged user")
    scratch = args.scratch.resolve(strict=True)
    root = Path(tempfile.mkdtemp(prefix="cups-", dir=scratch))
    if len(os.fsencode(root / "s")) > 100 or any(c.isspace() for c in str(root)):
        parser.error("choose a shorter, space-free scratch path for the CUPS socket/config")
    print(f"CUPS receipts: {root}", flush=True)
    env = dict(os.environ)
    for key in ("CUPS_SERVER", "CUPS_SERVERROOT", "CUPS_USER", "IPP_PORT", "CURL_CA_BUNDLE",
                "VELLUM_CUPS_NETRC", "SSL_CERT_FILE", "SSL_CERT_DIR"):
        env.pop(key, None)
    env.update(HOME=str(root / "home"), CUPS_SERVERROOT=str(root / "config"),
               CUPS_SERVER=str(root / "unconfigured.sock"), LC_ALL="C")
    with listener() as reserve, listener() as sink:
        port = reserve.getsockname()[1]
        cert, key = configure(root, port, env)
        launch = [args.cupsd.resolve(strict=True), "-c", root / "cupsd.conf", "-s", root / "cups-files.conf"]
        command(env, *launch, "-t")
        reserve.close()
        sink.listen()
        with (root / "cupsd.log").open("w") as log:
            daemon = subprocess.Popen([*launch, "-f"], env=env, stdout=log, stderr=subprocess.STDOUT)
            try:
                await_daemon(daemon, port)
                exercise(args.vellum.resolve(strict=True), root, port, sink, env, cert)
            finally:
                daemon.terminate()
                try:
                    daemon.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    daemon.kill()
                    daemon.wait()
                key.unlink()
    print("PASS: private CUPS IPP/IPPS, exact backend bytes, queue control and explicit TCP recovery")


if __name__ == "__main__":
    main()

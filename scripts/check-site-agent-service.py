#!/usr/bin/env python3
"""Exercise the Linux service command in the foreground, without installing it."""

import argparse
import json
import os
from pathlib import Path
import runpy
import shlex
import signal
import ssl
import stat
import subprocess
import tempfile
import threading
from contextlib import contextmanager, suppress


ROOT = Path(__file__).resolve().parents[1]
PROFILE = ROOT / "deploy/site-agent"
MANAGED = runpy.run_path(str(ROOT / "scripts/check-managed-print.py"))
PAYLOAD = b"^XA^FO20,20^FDVellum service restart fixture^FS^XZ"


def certificate(directory, name, purpose):
    cert = directory / f"{name}.pem"
    key = directory / f"{name}.key"
    args = [
        "openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
        "-noenc", "-days", "1", "-subj", f"/CN={name}", "-keyout", key, "-out", cert,
        "-addext", f"extendedKeyUsage={purpose}",
    ]
    if purpose == "serverAuth":
        args += ["-addext", "subjectAltName=IP:127.0.0.1"]
    result = subprocess.run(args, capture_output=True, text=True, timeout=15)
    assert result.returncode == 0, result.stderr
    return cert, key


class Request(MANAGED["SiteRequest"]):
    def authorized(self):
        peer = self.server
        received = self.connection.getpeercert(binary_form=True)
        if (received, self.headers.get("Authorization")) == peer.identity:
            return True
        self.send(401)
        return False

    def do_PUT(self):
        peer = self.server
        super().do_PUT()
        if len(peer.receipts) == 1:
            peer.first_receipt.set()
            # Hold the connection without acknowledging until the service stops.
            peer.first_stopped.wait(35)
        elif len(peer.receipts) == 2:
            peer.replayed.set()

    def do_POST(self):
        super().do_POST()
        if len(self.server.claim_keys) == 2:
            # The normal agent can only get here after syncing Acknowledged.
            self.server.next_poll.set()


class TLSFixture(MANAGED["SiteFixture"]):
    def __init__(self, server, clients):
        super().__init__(PAYLOAD, drop_receipt=True)
        self.RequestHandlerClass = Request
        self.claim["printer_id"] = "site-capture"
        self.first_receipt = threading.Event()
        self.first_stopped = threading.Event()
        self.replayed = threading.Event()
        self.next_poll = threading.Event()
        self.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.tls.minimum_version = ssl.TLSVersion.TLSv1_2
        self.tls.load_cert_chain(*server)
        for cert, _ in clients:
            self.tls.load_verify_locations(cert)
        self.tls.verify_mode = ssl.CERT_REQUIRED

    @property
    def endpoint(self):
        return f"https://127.0.0.1:{self.server_port}"

    def get_request(self):
        connection, address = super().get_request()
        connection.settimeout(5)
        try:
            return self.tls.wrap_socket(connection, server_side=True), address
        except OSError:
            connection.close()
            raise


@contextmanager
def foreground(command, env, state):
    with subprocess.Popen(
        command, env=env, cwd=state, start_new_session=True, umask=0o077,
        stdout=subprocess.DEVNULL,
    ) as process:
        try:
            yield process
        finally:
            with suppress(ProcessLookupError):
                os.killpg(process.pid, signal.SIGTERM)
            try:
                process.wait(timeout=8)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait(timeout=5)


def run(vellum, scratch):
    config = scratch / "etc"
    state = scratch / "state"
    credentials = config / "credentials"
    capture = state / "captures"
    credentials.mkdir(parents=True, mode=0o700)
    capture.mkdir(parents=True, mode=0o700)
    journal = state / "journal.jsonl"
    server = certificate(scratch, "server", "serverAuth")
    current = certificate(scratch, "agent-current", "clientAuth")
    rotated = certificate(scratch, "agent-rotated", "clientAuth")
    routes = json.loads((PROFILE / "routes.json").read_text())
    assert routes["site-capture"]["destination"]["type"] == "capture_file"
    routes["site-capture"]["destination"]["directory"] = str(capture)
    (config / "routes.json").write_text(json.dumps(routes))

    with TLSFixture(server, (current, rotated)) as peer:
        def select(pair, token):
            # Replace while the agent is stopped, as in the service instructions.
            (credentials / "client.pem").write_bytes(pair[0].read_bytes())
            (credentials / "client.key").write_bytes(pair[1].read_bytes())
            (credentials / "bearer").write_text(token + "\n")
            peer.identity = (ssl.PEM_cert_to_DER_cert(pair[0].read_text()), f"Bearer {token}")

        select(current, "synthetic-site-current")
        env = dict(os.environ, VELLUM_AGENT_ENDPOINT=peer.endpoint,
                   VELLUM_AGENT_ID="fixture-site", CURL_CA_BUNDLE=str(server[0]))
        unit = (PROFILE / "vellum-agent.service").read_text().replace("\\\n", " ")
        start = next(line.removeprefix("ExecStart=") for line in unit.splitlines()
                     if line.startswith("ExecStart="))
        command = [
            value.replace("/etc/vellum-agent", str(config))
            .replace("/var/lib/vellum-agent", str(state))
            .replace("${VELLUM_AGENT_ENDPOINT}", peer.endpoint)
            .replace("${VELLUM_AGENT_ID}", env["VELLUM_AGENT_ID"])
            for value in shlex.split(start)
        ]
        assert command[:3] == ["/usr/local/bin/vellum", "agent", "run"]
        assert "--once" not in command and "--allow-insecure-loopback" not in command
        command[0] = vellum
        init = [vellum, "agent", "init", *command[3:5], *command[7:]]
        assert command[3:7] == ["--journal", str(journal), "--routes", str(config / "routes.json")]
        subprocess.run(
            init, env=env, cwd=state, umask=0o077, check=True, timeout=30,
            stdout=subprocess.DEVNULL,
        )
        assert stat.S_IMODE(journal.stat().st_mode) == 0o600

        try:
            with foreground(command, env, state) as process:
                assert peer.first_receipt.wait(38), "service did not reach its first receipt"
                assert process.poll() is None
        finally:
            peer.first_stopped.set()
        assert process.returncode == -signal.SIGTERM
        records = [json.loads(line) for line in journal.read_text().splitlines()]
        assert [record["event"] for record in records] == [
            "initialized", "claim_key", "started", "finished",
        ]
        assert records[-2]["attempt_id"] == MANAGED["ATTEMPT"]
        output = capture / f'{MANAGED["JOB"]}.print'
        assert output.read_bytes() == PAYLOAD
        original = output.stat()
        assert stat.S_IMODE(original.st_mode) == 0o600

        select(rotated, "synthetic-site-rotated")
        with foreground(command, env, state) as restarted:
            assert peer.replayed.wait(38), "restarted service did not replay the receipt"
            assert peer.next_poll.wait(10), "restarted service did not resume polling after replay"
            assert restarted.poll() is None
        assert restarted.returncode == -signal.SIGTERM
        assert peer.receipts == [{"outcome": "captured"}] * 2 and peer.payload_reads == 1
        assert list(capture.iterdir()) == [output] and output.read_bytes() == PAYLOAD
        assert (output.stat().st_ino, output.stat().st_mtime_ns) == (original.st_ino, original.st_mtime_ns)
        records = [json.loads(line) for line in journal.read_text().splitlines()]
        assert [record["event"] for record in records].count("started") == 1
        assert [record["event"] for record in records].count("acknowledged") == 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("vellum", type=Path)
    parser.add_argument("--scratch", type=Path, required=True)
    args = parser.parse_args()
    assert os.geteuid() != 0, "run this fixture as an unprivileged user"
    with tempfile.TemporaryDirectory(dir=args.scratch, prefix="vellum-agent-service-") as directory:
        run(str(args.vellum.resolve(strict=True)), Path(directory))
    print("Site agent: SIGTERM and restart with rotated TLS credentials replayed one synced receipt.")
    print("One capture, one payload fetch, one START; polling resumed after acknowledgement.")


if __name__ == "__main__":
    main()

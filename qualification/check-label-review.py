"""Run both translated examples through the CLI and replay its reports to the SDK.

This loopback peer tests the example binaries, not authorization or the service.
The real API and storage fixtures run separately in Service CI.
"""

from http.server import BaseHTTPRequestHandler, HTTPServer
import json
from pathlib import Path
import runpy
import subprocess
import sys
from threading import Thread


ROOT = Path(__file__).resolve().parents[1]
FIXTURES = ROOT / "integrations/fixtures/label-review"
TENANT = "10000000-0000-4000-8000-000000000001"
# Reuse the service's duplicate-key, local reference and Draft 2020-12 helpers.
# Its main() (official OAI schema, router and Rust probes) runs only in Service CI.
CHECKER = runpy.run_path(str(ROOT / "service/scripts/check-openapi.py"))


def decode(raw):
    return json.loads(raw, object_pairs_hook=CHECKER["unique"])


API = decode((ROOT / "service/openapi.json").read_bytes())


def validate(name, part, *bodies):
    media = CHECKER["resolve"](API, part)["content"]["application/json"]
    validator = CHECKER["validator"](API, media["schema"])
    for body in bodies:
        error = next(validator.iter_errors(body), None)
        if error is not None:
            # Schema errors can otherwise include an entire label or image.
            raise SystemExit(f"{name}: {error.validator} failed at {error.json_path}")


def normalized(request):
    # The adapter already emitted typed source JSON. Only these defaults are
    # implicit in the documented ticket commands; preserve all fields and order.
    if "suite" not in request:
        return {"strict": True, **request}
    suite = request["suite"]
    cases = [{"expected": {}, "exclude_from_binding": [], **case} for case in suite["cases"]]
    return {**request, "suite": {**suite, "cases": cases}}


def run(args, body=b"", code=0, env=None):
    result = subprocess.run(args, input=body, stdout=subprocess.PIPE, timeout=20, env=env)
    if result.returncode != code:
        raise SystemExit(f"{args}: expected exit {code}, got {result.returncode}")
    return result.stdout


def review(cli, sdk, operation, request, code=0):
    body = json.dumps(request, separators=(",", ":")).encode()
    report = run([cli, "label", operation, "-"], body, code)
    posts = []

    class Replay(BaseHTTPRequestHandler):
        def do_POST(self):
            self.connection.settimeout(5)
            length = int(self.headers.get("Content-Length", 0))
            if not 0 < length <= 2 * 1024 * 1024:
                self.send_error(400)
                return
            posts.append((self.path, self.rfile.read(length)))
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(report)))
            self.end_headers()
            self.wfile.write(report)

        def log_message(self, *args):
            pass

    with HTTPServer(("127.0.0.1", 0), Replay) as peer:
        env = {"VELLUM_URL": f"http://127.0.0.1:{peer.server_port}", "VELLUM_TOKEN": "fixture"}
        thread = Thread(target=peer.serve_forever, args=(0.05,))
        thread.start()
        try:
            received = run([sdk, "--tenant", TENANT, operation], body, code, env)
        finally:
            peer.shutdown()
            thread.join()
    name = f"{operation}Label"
    _, suffix, _ = CHECKER["REVIEW"][name]
    path = f"/v1/tenants/{{tenant}}/{suffix}"
    op = API["paths"][path]["post"]
    if op["operationId"] != name or len(posts) != 1 or posts[0][0] != path.format(tenant=TENANT):
        raise SystemExit(f"{name}: expected exactly one POST on the documented tenant route")
    posted = decode(posts[0][1])
    local, sdk_report = decode(report), decode(received)
    validate(f"{name} request", op["requestBody"], request, posted)
    validate(f"{name} response", op["responses"]["200"], local, sdk_report)
    if posted != normalized(request):
        raise SystemExit(f"{name}: normalized SDK request differs from the CLI input")
    if sdk_report != local:
        raise SystemExit(f"{name}: SDK report differs from the CLI report")
    return local


def main(cli, sdk, translator):
    if API["openapi"] != "3.1.1":
        raise SystemExit("Expected OpenAPI 3.1.1")
    CHECKER["check_refs"](API, API)
    suite = decode((FIXTURES / "ticket.suite.json").read_bytes())
    mapping = FIXTURES / "ticket.mapping.json"
    for state, verdict, code in [("disabled", "fail", 2), ("enabled", "pass", 0)]:
        source = decode(run([translator, FIXTURES / f"ticket-{state}.xml", "--mapping", mapping]))
        inspect = review(cli, sdk, "inspect", {"source": source})
        preview = review(cli, sdk, "preview", {
            "source": source, "data": suite["cases"][0]["data"], "target": suite["target"],
        })
        report = review(cli, sdk, "verify", {"source": source, "suite": suite}, code)
        case, = report["cases"]
        if (inspect["status"] != "ready"
                or not inspect["identity"]["translation"]["adapter_reported"]
                or preview["status"] != "rendered" or case["render_status"] != "rendered"
                or case["id"] != suite["cases"][0]["id"] or report["target"] != suite["target"]
                or case["output"] != preview["output"] or report["verdict"] != verdict):
            raise SystemExit(f"{state}: unexpected translation, target receipt or verdict")
        for row, check in zip((1, 2), case["checks"], strict=True):
            location = check["location"]
            if (check["requirement_id"] != "seat-line" or check["verdict"] != verdict
                    or location["element_id"] != "details" or location["source_row"] != row
                    or (state == "enabled" and location["output_row"] != row)
                    or (state == "disabled" and (check["code"] != "required_output_missing"
                                                 or check.get("reason") != "inactive_source"))):
                raise SystemExit(f"{state}: wrong seat evidence for row {row}")
    print("LABEL_REVIEW_EXAMPLES_OK disabled and enabled tickets, all three operations")


if __name__ == "__main__":
    main(*sys.argv[1:])

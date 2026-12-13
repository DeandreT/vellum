"""Validate the deployed queries and their signal contract without Azure access."""

import json
import pathlib
import re
import sys


root = pathlib.Path("infra/telemetry")
contract = json.loads((root / "events.json").read_text())
monitor = json.loads((pathlib.Path(sys.argv[1]) / "monitor.json").read_text())
console_query = (root / "console.kql").read_text()
nullable_ages = ("oldest_uncompleted_age_seconds", "oldest_pending_outbox_age_seconds")
agent = "00000000-0000-4000-8000-000000000001"

# Exercise the output field contract in the actual transformation source using
# synthetic Rust tracing field bags. This is not an execution of Kusto.
selectors = {
    "queue_sample": ("logical_queue_depth", *nullable_ages),
    "ready_latency": ("ready_latency_seconds",),
    "agent_heartbeat": ("agent_id",),
    "receipt_committed": ("outcome",),
    "restore_operation": ("outcome",),
}
for fields in selectors.values():
    for field in fields:
        assert re.search(rf'"{field}", {field}\b', console_query), field
candidates = set(re.findall(r'"([a-z_]+)", \1\b', console_query))
assert candidates == {"event", *(field for fields in selectors.values() for field in fields)}

# Check jobs use bare stdout, not a tracing fields envelope. Only the exact
# verifier line may supply a digest. Keep invalid lines as redacted failures
# so an extra line cannot become an apparently unique success.
pattern = re.search(r"extract\(@'([^']+)', 1, Log\)", console_query).group(1)
proof = {"schema": "vellum.db-compat.v1", "database": "vellum", "history_sha256": "a"*64}
wire = json.dumps(proof, separators=(",", ":"))
assert re.fullmatch(pattern, wire).group(1) == proof["history_sha256"]
for invalid in (wire + wire, wire.replace("vellum\"", "other\""), wire[:-1]+',"payload":"sentinel"}'):
    assert not re.fullmatch(pattern, invalid)
assert 'check_stdout, pack("event", "invalid_role_stdout")' in console_query
assert all(key in console_query.split("| project", 1)[1] for key in
           ("_ResourceId", "JobName", "Stream", "ContainerName", "ContainerImage"))


def project(fields):
    event = fields["event"]
    if event not in contract["errors"] + contract["measurements"]:
        return None
    if event == "agent_heartbeat" and not re.fullmatch(
        r"[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}", fields["agent_id"]
    ):
        return None
    return {"event": event, **{field: fields.get(field) for field in selectors.get(event, ())}}


empty = {"event": "queue_sample", "logical_queue_depth": 0, **dict.fromkeys(nullable_ages)}
held = empty | {"oldest_uncompleted_age_seconds": 359}
pending = held | {"logical_queue_depth": 3, "oldest_pending_outbox_age_seconds": 184}
contact = {"event": "agent_heartbeat", "agent_id": agent}
failed = {"event": "queue_sample_failed"}
injected = {
    "payload": "synthetic-label-data",
    "password": "synthetic-password",
    "job_id": agent,
    "authorization": "Bearer fixture",
}
for expected in (empty, held, pending, contact, failed,
                 {"event": "release_schedule_iteration_failed"},
                 {"event": "receipt_committed", "outcome": "uncertain"},
                 {"event": "restore_operation", "outcome": "failed"},
                 {"event": "ready_latency", "ready_latency_seconds": 0.31}):
    assert project(expected | injected) == expected, expected
assert project(contact | {"agent_id": "sensitive-value"}) is None
assert project({"event": "unrecognized"} | injected) is None

resources = monitor["resources"]
if isinstance(resources, dict):
    resources = resources.values()
redaction = next(r for r in resources if r["type"] == "Microsoft.Insights/dataCollectionRules")
assert redaction["kind"] == "WorkspaceTransforms"
assert "redaction" in redaction["condition"]
assert [item["streams"][0] for item in redaction["properties"]["dataFlows"]] == [
    "Microsoft-Table-ContainerAppConsoleLogs", "Microsoft-Table-ContainerAppSystemLogs"
]
diagnostics = next(r for r in resources if r["type"] == "Microsoft.Insights/diagnosticSettings")
assert "alerts" in diagnostics["condition"]
assert diagnostics["name"] == "vellum-redacted-logs"
assert diagnostics["properties"]["logAnalyticsDestinationType"] == "Dedicated"
rules = {r["key"]: r for r in monitor["variables"]["rules"]}
assert set(rules) == {
    "service-errors", "uncertain-receipts", "job-age", "queue-age", "queue-depth",
    "worker-silence", "readiness-latency", "agent-contact", "restore-failure"
}
assert ".errors" in rules["service-errors"]["query"]
assert any(isinstance(value, dict) and "release_schedule_iteration_failed" in value.get("errors", [])
           for value in monitor["variables"].values())
assert 'event) == "queue_sample"' in monitor["variables"]["samples"]
assert "logical_queue_depth" in rules["queue-depth"]["query"]
assert "oldest_uncompleted_age_seconds" in rules["job-age"]["query"]
assert "oldest_pending_outbox_age_seconds" in rules["queue-age"]["query"]
assert "iff(Samples == 0, 1, 0)" in rules["worker-silence"]["query"]
assert "leftanti" in rules["agent-contact"]["query"]
assert 'outcome == "uncertain"' in rules["uncertain-receipts"]["query"]
restore_query = rules["restore-failure"]["query"]
system_transform = redaction["properties"]["dataFlows"][1]["transformKql"]
system_query = (root / "system.kql").read_text()
assert rules["restore-failure"]["severity"] == 1
assert 'outcome == "failed"' in restore_query
assert "| union (ContainerAppSystemLogs" in restore_query
assert restore_query.count('JobName == "') == 2
assert "Reason in~" in restore_query and ".terminalJobFailureReasons" in restore_query
assert "variables('system')" in system_transform
assert ".terminalJobFailureReasons" in monitor["variables"]["system"]
assert "Reason in~ (dynamic(__TERMINAL__))" in system_query
terminal_reasons = contract["terminalJobFailureReasons"]
assert set(terminal_reasons) == {"DeadlineExceeded", "BackoffLimitExceeded"}
assert any(isinstance(value, dict) and value.get("terminalJobFailureReasons") == terminal_reasons
           for value in monitor["variables"].values())
assert "Log" not in system_query.split("project", 1)[1]
print("Compiled Azure redaction and alert contracts passed against synthetic tracing fields.")

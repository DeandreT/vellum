"""Disposable ACA control-plane responses for test-restore-activation.sh only."""
import json
import os
import re
import sys
from pathlib import Path


args = sys.argv[1:]
env = os.environ
state = Path(env["STATE_FILE"])
fault = env.get("FAULT")
base = f"/subscriptions/{env['AZURE_SUBSCRIPTION_ID']}/resourceGroups/{env['GROUP']}/providers"
app = base + "/Microsoft.App"
identity = base + "/Microsoft.ManagedIdentity/userAssignedIdentities/vellum-"
registry = "vellumregistry.azurecr.io/vellum-service@"
host = env["RESTORED_HOST"]
client = "00000000-0000-4000-8000-000000000090"


def arg(key):
    return args[args.index(key) + 1]


def write(text):
    with state.open("a") as out:
        print(text, file=out)


def reply(value):
    print(json.dumps(value))
    sys.exit(0)


command = " ".join(args[:3])
if args[:2] == ["identity", "show"]:
    reply(client)
if command == "monitor log-analytics workspace":
    reply("workspace")
if command == "containerapp ingress traffic":
    weights = args[args.index("--revision-weight")+1:args.index("--only-show-errors")]
    assert args == ["containerapp", "ingress", "traffic", "set", "-g", env["GROUP"], "-n",
                    "vellum-api", "--revision-weight", *weights, "--only-show-errors", "-o", "none"]
    write("switch " + " ".join(weights))
    sys.exit(0)
if command == "containerapp job start" and arg("-n") == "vellum-migrate":
    write("migrated")
    print("vellum-migrate-test")
    sys.exit(0)
if args[:2] == ["resource", "wait"]:
    sys.exit(0)
if args[:2] == ["resource", "show"] and "vellum-migrate" in arg("--ids"):
    print("Succeeded")
    sys.exit(0)
if command == "containerapp job show" or args[:2] == ["containerapp", "show"]:
    name = arg("-n")
    role = name.split("-")[-1]
    if fault == "missing" and "-check-" in name:
        sys.exit(2)
    principal = identity + ("migrate" if fault == "wrong-role" else role)
    secret = {"name": "database-url", "identity": principal,
              "keyVaultUrl": f"https://fixture.vault.azure.net/secrets/db-{role}/{env['DB_VERSION']}"}
    config = {"secrets": [secret], "triggerType": "Manual", "replicaRetryLimit": 0,
              "manualTriggerConfig": {"parallelism": 1, "replicaCompletionCount": 1}}
    reply({"tags": {"instanceId": env["INSTANCE"]},
           "identity": {"userAssignedIdentities": {principal: {}, identity+"pull": {}}},
           "properties": {"environmentId": app+"/managedEnvironments/vellum-apps",
                          "latestReadyRevisionName": f"vellum-{role}--qualified", "configuration": config}})
if command == "containerapp revision show":
    name = arg("--revision")
    role = arg("-n").split("-")[-1]
    old = name.endswith("--previous") or (env["FIXTURE"] == "live" and role != "api")
    image = registry + env["OLD_IMAGE" if old else "IMAGE_DIGEST"]
    if fault == "moved" and old and "check api previous" in state.read_text():
        image = registry + env["IMAGE_DIGEST"]
    values = {"VELLUM_MODE": "azure", "AZURE_CLIENT_ID": client,
              "VELLUM_EXPECTED_DATABASE_HOST": "other" if fault == "wrong-host" else host,
              "VELLUM_CLAIM_EPOCH": "old" if fault == "stale-epoch" else env["EXPECTED_EPOCH"]}
    container = {"name": "vellum", "args": [role], "image": image,
                 "env": [{"name": k, "value": v} for k, v in values.items()]
                        + [{"name": "DATABASE_URL", "secretRef": "database-url"}]}
    reply({"name": name, "properties": {"active": True, "healthState": "Healthy",
           "runningState": "Running", "template": {"containers": [container]}}})
if command == "containerapp job start":
    job = arg("-n")
    role = job.split("-")[-1]
    assert role in ("api", "agent", "worker") and job == "vellum-check-" + role
    spec = json.loads(Path(arg("--yaml")).read_text())
    container, = spec["containers"]
    values = {item["name"]: item.get("value", item.get("secretRef")) for item in container["env"]}
    assert container["args"] == ["check-compatibility"] and values["DATABASE_URL"] == "database-url"
    assert values["VELLUM_EXPECTED_DATABASE_HOST"] == host and values["AZURE_CLIENT_ID"] == client
    assert values["CHECK_EPOCH"] == env["CLAIM_EPOCH"] and values["CHECK_INSTANCE"] == env["INSTANCE"]
    revision = values["CHECK_REVISION"]
    suffix = "planned" if "@" in revision else revision.split("--")[-1]
    if env["FIXTURE"] == "live":
        old = suffix != "planned" and role in ("agent", "worker")
        assert container["image"] == registry + env["OLD_IMAGE" if old else "IMAGE_DIGEST"]
        assert values["CHECK_SOURCE"] == env["PRIOR_SOURCE" if old else "SOURCE_COMMIT"]
    write(f"check {role} {suffix}")
    execution = job + "-" + values["CHECK_NONCE"][:8]
    state.with_name(execution).write_text(json.dumps([spec, suffix]))
    reply({"name": execution})

if args[:2] == ["resource", "show"]:
    execution = arg("--ids").split("/")[-1]
    template, suffix = json.loads(state.with_name(execution).read_text())
    container = template["containers"][0]
    if fault == "stale-execution":
        next(v for v in container["env"] if v["name"] == "CHECK_NONCE")["value"] = "old"
    failed = ((fault == "legacy" and suffix == "previous") or fault == "failed"
              or (fault == "worker" and "check-worker" in execution))
    reply({"id": arg("--ids"), "properties": {"template": template, "status": "Failed" if failed else "Succeeded"}})
if command == "monitor log-analytics query":
    query = arg("--analytics-query")
    executions = re.findall(r"'(vellum-check-[a-z]+-[a-f0-9]+)'", query)
    assert executions and "Stream == 'stdout'" in query
    now = float(state.with_suffix(".clock").read_text())
    rows = []
    for execution in executions:
        template, suffix = json.loads(state.with_name(execution).read_text())
        if (fault == "missing-log" and suffix == "previous") or (fault == "delayed" and now < 600):
            continue
        proof = {"schema": "vellum.db-compat.v1", "database": "other" if fault == "wrong-db" else "vellum",
                 "history_sha256": ("b" if fault == "wrong-history" and suffix == "previous" else "a") * 64}
        row = {"JobName": execution, "ContainerName": "vellum",
               "ContainerImage": "other" if fault == "wrong-image" else template["containers"][0]["image"],
               "Log": "" if fault == "empty" else json.dumps(proof)}
        rows.append(row)
        if fault == "duplicate":
            rows.append(row)
    reply(rows)
sys.exit(2)

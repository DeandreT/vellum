"""Run the signed service verifier in pre-provisioned, private ACA role jobs."""
import json
import os
import re
import secrets
import subprocess
import sys
import tempfile
from pathlib import Path
from time import monotonic, sleep
from uuid import UUID


def require(ok, message):
    if not ok:
        raise ValueError(message)


def unique(items):
    result = dict(items)
    require(len(result) == len(items), "ambiguous object")
    return result


def az(*args, timeout=150):
    raw = subprocess.check_output(["az", *args, "--only-show-errors", "-o", "json"],
                                  timeout=timeout, stderr=subprocess.DEVNULL)
    return json.loads(raw, object_pairs_hook=unique)


def env_map(container):
    return unique([(v["name"], (v.get("value"), v.get("secretRef"))) for v in container["env"]])


def single(template):
    require(not template.get("initContainers"), "unexpected init container")
    container, = template["containers"]
    require(container["name"] == "vellum" and not container.get("command"), "unexpected entrypoint")
    return container


class Target:
    def __init__(self, host, vault):
        self.name = os.environ["VELLUM_NAME"]
        self.group = os.environ["GROUP"]
        self.instance = os.environ["INSTANCE"]
        self.epoch = os.environ["CLAIM_EPOCH"]
        require(UUID(self.epoch).int and str(UUID(self.epoch)) == self.epoch, "missing rollout epoch")
        self.versions = json.loads(os.environ["DB_SECRET_VERSIONS"], object_pairs_hook=unique)
        self.host = host
        self.vault = vault
        require(re.fullmatch(r"[a-z0-9-]+\.postgres\.database\.azure\.com", host)
                and re.fullmatch(r"https://[a-z0-9-]+\.vault\.azure\.net/", vault), "invalid foundation")
        self.base = f"/subscriptions/{os.environ['AZURE_SUBSCRIPTION_ID']}/resourceGroups/{self.group}/providers"
        self.environment = f"{self.base}/Microsoft.App/managedEnvironments/{self.name}-apps"
        self.pull = f"{self.base}/Microsoft.ManagedIdentity/userAssignedIdentities/{self.name}-pull"
        self.workspace = az("monitor", "log-analytics", "workspace", "show", "-g", self.group,
                            "-n", self.name + "-logs", "--query", "customerId")
        self.history = None

    def role(self, role):
        name = f"{self.name}-{role}"
        identity = f"{self.base}/Microsoft.ManagedIdentity/userAssignedIdentities/{name}"
        client = az("identity", "show", "-g", self.group, "-n", name, "--query", "clientId")
        require(UUID(client).int and re.fullmatch("[a-f0-9]{32}", self.versions[role]), "invalid role pin")
        values = {"VELLUM_MODE": "azure", "VELLUM_EXPECTED_DATABASE_HOST": self.host,
                  "AZURE_CLIENT_ID": client}
        if os.environ["STAGE"] != "sandbox":
            values["VELLUM_DB_AUTH"] = "managed-identity"
        env = [{"name": k, "value": v} for k, v in values.items()]
        env.append({"name": "DATABASE_URL", "secretRef": "database-url"})
        return identity, env

    def verify_config(self, resource, role, identity):
        props = resource["properties"]
        require(resource["tags"]["instanceId"] == self.instance and props["environmentId"] == self.environment
                and set(resource["identity"]["userAssignedIdentities"]) == {identity, self.pull},
                "wrong environment or workload identity")
        config = props["configuration"]
        secret, = config["secrets"]
        require(secret["name"] == "database-url" and secret["identity"] == identity
                and secret["keyVaultUrl"] == f"{self.vault}secrets/db-{role}/{self.versions[role]}",
                "wrong role secret")
        return config

    def revision(self, role, revision, image, incumbent=False):
        name = f"{self.name}-{role}"
        app = az("containerapp", "show", "-g", self.group, "-n", name)
        identity, env = self.role(role)
        self.verify_config(app, role, identity)
        if revision and role != "api":
            require(revision == app["properties"]["latestReadyRevisionName"], "incumbent changed")
        revision = revision or app["properties"]["latestReadyRevisionName"]
        require(re.fullmatch(re.escape(name) + r"--[a-z0-9-]+", revision), "invalid named revision")
        result = az("containerapp", "revision", "show", "-g", self.group, "-n", name, "--revision", revision)
        props = result["properties"]
        require(result["name"] == revision and props["active"] is True and
                (props["runningState"] == "Running" if role == "worker" else props["healthState"] == "Healthy"),
                "unhealthy revision")
        container = single(props["template"])
        actual = env_map(container)
        expected = env_map({"env": env})
        if role == "agent":
            epoch = os.environ["EXPECTED_EPOCH"] if incumbent else self.epoch
            expected["VELLUM_CLAIM_EPOCH"] = (epoch, None)
        require(container["args"] == [role] and (not image or container["image"] == image)
                and expected.items() <= actual.items()
                and actual.get("VELLUM_DB_AUTH") == expected.get("VELLUM_DB_AUTH"),
                "revision, role configuration or generation changed")
        return revision, container["image"]

    def check(self, role, revision, image, source):
        identity, env = self.role(role)
        job = f"{self.name}-check-{role}"
        resource = az("containerapp", "job", "show", "-g", self.group, "-n", job)
        config = self.verify_config(resource, role, identity)
        manual = config["manualTriggerConfig"]
        require(config["triggerType"] == "Manual" and config["replicaRetryLimit"] == 0
                and manual["parallelism"] == manual["replicaCompletionCount"] == 1, "unsafe runner")
        # An execution must echo this fresh context in its own ARM template.
        # Neither environment approvals nor previously collected logs are verdicts.
        nonce = secrets.token_hex(16)
        env.extend({"name": key, "value": value} for key, value in {
            "CHECK_NONCE": nonce, "CHECK_REVISION": revision, "CHECK_SOURCE": source,
            "CHECK_INSTANCE": self.instance, "CHECK_EPOCH": self.epoch}.items())
        spec = {"name": "vellum", "image": image, "args": ["check-compatibility"], "env": env,
                "resources": {"cpu": 0.5, "memory": "1Gi"}}
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp, "execution.json")
            path.write_text(json.dumps({"containers": [spec]}))
            execution = az("containerapp", "job", "start", "-g", self.group, "-n", job,
                           "--yaml", str(path))["name"]
        require(re.fullmatch(job + r"-[a-z0-9-]+", execution), "unknown execution")
        rid = f"{self.base}/Microsoft.App/jobs/{job}/executions/{execution}"
        args = ["--ids", rid, "--api-version", "2025-01-01"]
        subprocess.run(["az", "resource", "wait", *args, "--interval", "5", "--timeout", "120",
                        "--custom", "properties.status == 'Succeeded' || properties.status == 'Failed' || properties.status == 'Stopped'"],
                       timeout=135, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        result = az("resource", "show", *args)
        props = result["properties"]
        require(result["id"] == rid and props["status"] == "Succeeded", "role verifier failed")
        executed = single(props["template"])
        require(executed["args"] == spec["args"] and executed["image"] == image
                and env_map(executed) == env_map(spec), "stale or mismatched execution")
        return execution

    def collect(self, executions):
        # One ingestion window for the whole phase, not one per leg. Re-read
        # all rows so a late duplicate cannot hide behind an earlier result.
        deadline = monotonic() + 12 * 60
        names = ", ".join(f"'{name}'" for name in executions)
        query = ("ContainerAppConsoleLogs | where _ResourceId =~ '" + self.environment +
                 "' and JobName in (" + names + ") and Stream == 'stdout'"
                 " | project JobName, ContainerName, ContainerImage, Log")
        while True:
            remaining = deadline - monotonic()
            require(remaining > 0, "diagnostics deadline expired")
            rows = az("monitor", "log-analytics", "query", "-w", self.workspace,
                      "--analytics-query", query, timeout=min(150, remaining))
            require(isinstance(rows, list) and monotonic() < deadline, "invalid or late diagnostics")
            seen = set()
            for line in rows:
                execution = line["JobName"]
                require(execution in executions and execution not in seen, "ambiguous execution")
                seen.add(execution)
                self.validate_line(line, executions[execution][2])
            if seen == executions.keys():
                break
            sleep(min(30, max(0, deadline - monotonic())))
        for execution, (role, revision, image, source) in executions.items():
            print(f"Verified {execution} {self.instance} {self.host}/vellum {self.epoch} "
                  f"{role} {revision} {source} {image} {self.history}")

    def validate_line(self, line, image):
        # Dedicated ACA diagnostics store one row per line, without its LF.
        require(line["ContainerName"] == "vellum"
                and line["ContainerImage"] == image and len(line["Log"].splitlines()) == 1, "unbound stdout")
        proof = json.loads(line["Log"], object_pairs_hook=unique)
        history = proof["history_sha256"]
        require(proof == {"schema": "vellum.db-compat.v1", "database": "vellum", "history_sha256": history}
                and re.fullmatch("[0-9a-f]{64}", history) and self.history in (None, history),
                "incompatible database history")
        self.history = history


def main(mode, host, vault, image, stable, incumbent=""):
    target = Target(host, vault)
    source = os.environ["SOURCE_COMMIT"]
    if mode == "traffic":
        generation = target.revision("agent", None, None)
        legs = [("api", os.environ["API_REVISION"], image, source)]
        if stable:
            legs.append(("api", os.environ["STABLE_API_REVISION"], stable, os.environ["STABLE_SOURCE_COMMIT"]))
    else:
        require(mode in ("rollout", "restore-ingress"), "unknown admission")
        pins = json.loads(incumbent, object_pairs_hook=unique) if incumbent else {}
        legs = []
        for role in ("api", "agent", "worker"):
            if incumbent:
                pin = pins[role]
                old, _ = target.revision(role, pin["revision"], pin["image"], True)
                legs.append((role, old, pin["image"], pin["source"]))
            if mode == "restore-ingress":
                revision, _ = target.revision(role, stable if role == "api" else None, image)
            else:
                # No ACA revision exists until application create. Bind the planned
                # role to this fenced deployment, whose template pins the digest.
                revision = f"{target.name}-{role}@{os.environ['GITHUB_RUN_ID']}-{os.environ['GITHUB_RUN_ATTEMPT']}"
            legs.append((role, revision, image, source))
    executions = {}
    for role, revision, digest, commit in legs:
        if mode == "traffic":
            target.revision(role, revision, digest)
        execution = target.check(role, revision, digest, commit)
        require(execution not in executions, "repeated execution")
        executions[execution] = role, revision, digest, commit
    target.collect(executions)
    for role, revision, digest, _ in legs:
        if "@" not in revision:
            target.revision(role, revision, digest, bool(incumbent))
    if mode == "traffic":
        require(target.revision("agent", None, None) == generation, "rollout changed")


def cli():
    try:
        main(*sys.argv[1:])
    except (KeyError, ValueError, TypeError, AttributeError, OSError, subprocess.SubprocessError):
        sys.exit("Role compatibility could not be established; keep activation and traffic closed.")


if __name__ == "__main__":
    cli()

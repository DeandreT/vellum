import json
import pathlib
import sys


compiled = pathlib.Path(sys.argv[1])


def load(name):
    return json.loads((compiled / f"{name}.json").read_text())


def by_type(template, tail):
    resources = template["resources"]
    if isinstance(resources, dict):
        resources = resources.values()
    return [r for r in resources if r["type"].split("/")[-1] == tail]


def one(template, tail):
    (resource,) = by_type(template, tail)
    return resource


def modules(template):
    return [r["properties"]["template"] for r in by_type(template, "deployments")]


foundation = load("foundation")
assert foundation["parameters"]["postgresAdminPassword"]["type"] == "securestring"
apps_environment = one(foundation, "managedEnvironments")["properties"]
assert apps_environment["workloadProfiles"] == [
    {"name": "Consumption", "workloadProfileType": "Consumption"}
]
assert apps_environment["appLogsConfiguration"]["destination"] == "azure-monitor"
assert len(one(foundation, "budgets")["properties"]["notifications"]) == 2
assert one(foundation, "storageAccounts")["properties"]["allowSharedKeyAccess"] is False
assert one(foundation, "storageAccounts")["properties"]["publicNetworkAccess"] == "Disabled"
assert one(foundation, "vaults")["properties"]["publicNetworkAccess"] == "Disabled"
postgres = one(foundation, "flexibleServers")
for field in ("privateDnsZoneArmResourceId", "delegatedSubnetResourceId", "publicNetworkAccess"):
    assert field in json.dumps(postgres["properties"])
assert foundation["outputs"]["pullAssignmentId"]
assert not by_type(foundation, "registries")
assert one(load("registry"), "registries")["properties"]["adminUserEnabled"] is False

workloads = load("workloads")
(runtime,) = modules(workloads)
app = one(runtime, "containerApps")["properties"]
assert app["workloadProfileName"] == "Consumption"
assert app["template"]["scale"]["minReplicas"] == 1
assert "null()" in app["configuration"]["ingress"]
assert "require" in runtime["variables"]["ingress"]["clientCertificateMode"]
assert runtime["variables"]["health"]["httpGet"]["path"] == "/healthz"
assert app["configuration"]["identitySettings"][0]["lifecycle"] == "None"
container = app["template"]["containers"][0]
for name in (
    "VELLUM_MODE", "DATABASE_URL", "VELLUM_EXPECTED_DATABASE_HOST", "AZURE_CLIENT_ID", "VELLUM_BLOB_URL",
    "VELLUM_QUEUE_URL", "VELLUM_LISTEN", "VELLUM_ENTRA_TENANT",
    "VELLUM_ENTRA_AUDIENCE", "VELLUM_CLAIM_EPOCH", "VELLUM_STUDIO_DIST",
):
    assert name in json.dumps(container["env"]), name

spa = "VELLUM_ENTRA_SPA_CLIENT_ID"
assert workloads["parameters"]["entraSpaClientId"]["defaultValue"] == ""
assert spa in json.dumps(container["env"])
for job_template in (workloads, load("role-check"), load("recovery"), load("fence")):
    assert spa not in json.dumps(by_type(job_template, "jobs"))

migration = one(workloads, "jobs")
assert migration["properties"]["configuration"]["triggerType"] == "Manual"
assert migration["properties"]["template"]["containers"][0]["args"] == ["migrate"]
assert "migration" in migration["condition"]
assert "application" in one(workloads, "deployments")["condition"]
assert "vellum-service@" in json.dumps(workloads["variables"]["image"])
assert "vellum-operations@" in json.dumps(one(load("fence"), "jobs"))
assert one(load("fence"), "jobs")["properties"]["template"]["containers"][0]["args"] == ["status"]
assert one(load("recovery"), "jobs")["properties"]["template"]["containers"][0]["args"] == ["recover-job"]


rights = [
    "ba92f5b4-2d11-453d-a403-e96b0029c9fe",
    "2a2b9908-6ea1-4ae2-8e65-a410df84e7d1",
    "974c5e8b-45b9-4653-ba55-5f855dd0fb88",
]
storage_roles = next(m for m in modules(foundation) if len(by_type(m, "roleAssignments")) == 4)
assert all(guid in json.dumps(storage_roles["variables"]) for guid in rights)
for resource in by_type(storage_roles, "roleAssignments"):
    assert "containers" in resource["scope"] or "queues" in resource["scope"]
for resource in by_type(load("bindings"), "roleAssignments"):
    assert "vaults/secrets" in resource["scope"]

workflow_dir = pathlib.Path(".github/workflows")
for name in ("azure-image.yml", "azure-deploy.yml", "azure-operations.yml", "azure-recovery.yml"):
    workflow = (workflow_dir / name).read_text()
    assert "workflow_dispatch:" in workflow and "github.ref == 'refs/heads/main'" in workflow
    assert "pull_request" not in workflow and "secrets." not in workflow
print("Compiled Azure platform contract passed.")

"""Check the shipped OpenAPI document against the OAI schema, Axum and Serde."""

import argparse
import hashlib
from http import HTTPStatus
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
from urllib.request import urlopen

from jsonschema import Draft202012Validator, FormatChecker, ValidationError


SERVICE = Path(__file__).resolve().parents[1]
STANDARD = "https://spec.openapis.org/oas/3.1/schema/2025-09-15"
SHA256 = "d0a3955182364c7b5fdebfd0583ecad259a870b4a2fe86a1b0fe8785f8224fed"
METHODS = {"get", "put", "post", "delete", "options", "head", "patch", "trace"}
HANDLERS = {
    "health": "|| async { StatusCode::NO_CONTENT }",
    "publishRevision": "publish",
    "submitJob": "submit",
    "jobStatus": "job_status",
    "releaseSnapshot": "snapshot",
    "createCandidate": "candidate",
    "transitionRelease": "transition",
    "scheduleRelease": "schedule",
    "activePublication": "publication",
    "lookupOrder": "order",
    "operatorContext": "context",
    "seedCounter": "seed_counter",
    "jobInstances": "job_instances",
    "reprintJob": "reprint_job",
    "claimAttempt": "claim",
    "unresolvedAttempts": "unresolved",
    "attemptPayload": "payload",
    "recordReceipt": "receipt",
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def unique(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, f"duplicate JSON key: {key}")
        result[key] = value
    return result


def resolve(doc, node):
    ref = node.get("$ref")
    if not ref:
        return node
    require(ref.startswith("#/components/"), f"expected local component: {ref}")
    target = doc
    for field in ref[2:].split("/"):
        require(field in target, f"missing reference: {ref}")
        target = target[field]
    return target


def check_refs(doc, node):
    if isinstance(node, dict):
        resolve(doc, node)
        for child in node.values():
            check_refs(doc, child)
    elif isinstance(node, list):
        for child in node:
            check_refs(doc, child)


def function(source, name):
    # rustfmt places the closing brace of a module-level function in column 1.
    match = re.search(rf"(?ms)^(?:pub(?:\(\w+\))? )?(?:async )?fn {name}\s*\(.*?^}}", source)
    require(match, f"cannot locate top-level function {name}")
    return match[0]


def routes(sources):
    # All service routers use literal paths and Axum method constructors.
    # Scan child modules too, not just calls in api::router. Refuse unfamiliar
    # dispatch syntax rather than silently losing an operation.
    found = {}
    pending = ["api"]
    visited = set()
    while pending:
        name = pending.pop()
        require(name not in visited, f"duplicate router merge: {name}")
        visited.add(name)
        text = function(sources[name], "router" if name == "api" else "routes")
        text = re.sub(r"(?m)^\s*//.*$", "", text)
        for merge in re.finditer(r"\.\s*merge\s*\(", text):
            child = re.match(r"\s*(super::)?(\w+)::routes\(\s*\)\s*,?\s*\)", text[merge.end():])
            require(child, f"{name}: update discovery for nonstandard merge")
            module = (name.rpartition("/")[0] + "/" if child[1] else "") + child[2]
            candidates = [key for key in (module, f"{module}/routes") if key in sources]
            routers = [key for key in candidates if re.search(r"\bfn routes\s*\(", sources[key])]
            require(len(routers) == 1, f"{name}: cannot resolve {module}::routes: {routers}")
            pending.extend(routers)
        for call in re.finditer(r"\.\s*(route|route_service|nest|nest_service)\s*\(", text):
            route = re.match(r'\s*"([^"]+)"\s*,\s*([a-z]+)\s*\(([^()]*)\)'
                             r'(\.layer\(map_response\(no_store\)\))?\s*,?\s*\)', text[call.end():])
            require(call[1] == "route" and route and route[2] in METHODS,
                    f"{name}: unsupported router expression: {text[call.start():call.start()+90]}")
            item = (route[1], route[2])
            require(item not in found, f"duplicate Axum operation: {item}")
            # Publish and submit explicitly return different statuses for
            # admission and replay. Check the actual branches, not just samples.
            handler = route[3].strip()
            require(bool(route[4]) == (name == "release/lookup" and route[2] == "get"
                                       and handler == "context"),
                    f"{item}: unexpected or missing context response layer")
            found[item] = handler
            if handler in {"publish", "submit", "seed_counter", "reprint_job"}:
                body = function(sources[name], handler)
                codes = {HTTPStatus[status].value for status in
                         re.findall(r"StatusCode::([A-Z_]+)", body)}
                require(codes == {200, 201}, f"{handler}: review replay statuses {codes}")
    for name in sources.keys() - visited:
        require(not re.search(r"\.\s*(route|route_service|nest|nest_service)\s*\(", sources[name]),
                f"{name}: router not reached from api::router")
    return found


def operations(doc, actual):
    declared = {}
    for path, entry in doc["paths"].items():
        for method in METHODS.intersection(entry):
            op = entry[method]
            name = op["operationId"]
            require(name not in declared, f"duplicate operationId: {name}")
            declared[name] = (path, method, op)
            params = [resolve(doc, p) for p in op.get("parameters", [])]
            keys = {(p["in"], p["name"]) for p in params if p["required"]}
            expected = {("path", field) for field in re.findall(r"{([^}]+)}", path)}
            if name in ("submitJob", "claimAttempt", "reprintJob"):
                expected.add(("header", "Idempotency-Key"))
            require(keys == expected, f"{name}: required parameters {keys} != {expected}")
            security = [{"Human": []}]
            if path.startswith("/v1/agent/"):
                security = [{"Agent": [], "AgentCertificate": []}]
                require(entry.get("servers") and entry["servers"] != doc["servers"],
                        f"{name}: must target the dedicated agent listener")
            elif path == "/healthz":
                security = []
            require(op["security"] == security, f"{name}: wrong security requirements")
    listed = {(path, method) for path, method, _ in declared.values()}
    require(listed == actual.keys(),
            f"undocumented: {actual.keys() - listed}; not registered: {listed - actual.keys()}")
    for name, (path, method, _) in declared.items():
        handler = actual[path, method]
        require(HANDLERS.get(name) == handler,
                f"{method} {path}: {name} does not match handler {handler}")
    return {name: op for name, (_, _, op) in declared.items()}


def validator(doc, schema):
    return Draft202012Validator({"components": doc["components"], **schema},
                                format_checker=FormatChecker())


def wire(doc, ops, samples):
    context = ops["operatorContext"]["responses"]
    require(set(context) == {"200", "400", "401", "403", "404", "503"}, "context statuses")
    for status, response in context.items():
        cache = resolve(doc, response["headers"]["Cache-Control"])
        require(cache["required"] and cache["schema"]["const"] == "no-store",
                f"context {status}: missing no-store")
    for name, cases in samples.items():
        op = ops[name]
        for case, body in cases.items():
            status = case.partition(":")[0]
            if status == "request":
                part = op["requestBody"]
                require(part["required"], f"{name}: body must be required")
            else:
                part = resolve(doc, op["responses"][status])
            schema = part["content"]["application/json"]["schema"]
            try:
                validator(doc, schema).validate(body)
            except ValidationError as error:
                raise ValueError(f"{name} {status} {error.json_path}: {error.message}") from error
    for name in ("health", "claimAttempt", "recordReceipt"):
        require("content" not in ops[name]["responses"]["204"], f"{name}: expected empty 204")
    require("application/octet-stream" in ops["attemptPayload"]["responses"]["200"]["content"],
            "payload must be raw bytes")


def controls(doc, sources, ops, samples):
    api = sources["api"]
    agent = sources["agent"]
    lookup = sources["release/lookup"]
    layered = "get(context).layer(map_response(no_store))"
    for replacement in ("get(context)", "get(publication).layer(map_response(no_store))",
                        "get(context).layer(map_response(other))"):
        try:
            routes(sources | {"release/lookup": lookup.replace(layered, replacement)})
        except ValueError:
            continue
        raise ValueError(f"unexpected context expression accepted: {replacement}")
    moved = '.route("/v1/agent/claims", post(claim))'
    mutations = {
        "wrong method": {"api": api.replace('"/healthz", get(', '"/healthz", post(')},
        "extra route": {"agent": agent.replace(moved, moved + '.route("/extra", get(payload))')},
        "swapped handlers": {"api": api.replace("post(publish)", "post(tmp)")
                             .replace("post(submit)", "post(publish)").replace("post(tmp)", "post(submit)")},
        "unreachable route": {"agent": agent.replace(moved, "") +
                              "\nfn unused() -> Router<App> {\n    Router::new()" + moved + "\n}\n"},
    }
    for label, change in mutations.items():
        changed = routes(sources | change)
        try:
            operations(doc, changed)
        except ValueError:
            continue
        raise ValueError(f"{label} went undetected")
    nested = {"api": "fn router() {\n    router.merge(parent::routes())\n}",
              "parent/routes": "fn routes() {\n    router.merge(super::child::routes())\n}",
              "parent/child": 'fn routes() {\n    router.route("/nested", put(save))\n}'}
    require(routes(nested) == {("/nested", "put"): "save"}, "missed nested router")
    # Inject a valid direct record into the actual serialized lookup. Check both
    # the component and the response schema selected by the operation.
    leaked = {**samples["lookupOrder"]["200"], "data": samples["submitJob"]["request"]["data"]}
    response = resolve(doc, ops["lookupOrder"]["responses"]["200"])
    schema = response["content"]["application/json"]["schema"]
    require(not validator(doc, schema).is_valid(leaked), "lookupOrder 200 accepted full order data")
    for status, body in samples["operatorContext"].items():
        part = ops["operatorContext"]["responses"][status]
        check = validator(doc, part["content"]["application/json"]["schema"])
        require(not check.is_valid({**body, "data": leaked["data"]}), f"context {status}: order data")
        if status == "200":
            require(not check.is_valid({}) and not check.is_valid({"operator_id": "not-a-uuid"}),
                    "context must require an operator UUID")
        else:
            require(not check.is_valid({**body, **samples["operatorContext"]["200"]}),
                    f"context {status}: operator identity disclosed")
    cases = [
        ("Lookup", leaked),
        ("Submit", {**samples["submitJob"]["request"], "extra": True}),
        ("Submit", {**samples["submitJob"]["request:lookup"], "data": {}}),
        ("LookupJob", {**samples["submitJob"]["request:lookup"], "publication_proof": {}}),
        ("TimedChange", {**samples["scheduleRelease"]["request"], "action": "approve"}),
        ("Submit", {**samples["submitJob"]["request:batch"], "data": {}}),
        ("ProductionRecord", {"record_id": "A", "serial_count": None, "data": {}}),
        ("Reprint", {"instance_ids": [], "reason": "Duplicate"}),
        ("Instance", {**samples["jobInstances"]["200"][0], "serial": 43}),
        ("Submitted", {"job_id": "not-a-uuid"}),
        ("Receipt", {"outcome": "printed"}),
        ("Value", {"type": "integer", "value": "24"}),
        ("Value", {"type": "date", "value": "2026-02-30"}),
    ]
    for name, bad in cases:
        require(not validator(doc, doc["components"]["schemas"][name]).is_valid(bad),
                f"{name}: invalid control accepted: {bad}")
    published = samples["publishRevision"]
    require(published["request:table"]["manifest"]["template_schema_version"] == 1,
            "lookup declarations alone must not require a newer template")
    tagged = samples["submitJob"]["request:table"]["data"]["destination"]
    table = tagged["value"]
    check = validator(doc, doc["components"]["schemas"]["Value"])
    require(check.is_valid({**tagged, "value": {**table, "rows": []}}), "empty table rejected")
    for change in ({"columns": {}}, {"columns": {"code": "lookup_table"}},
                   {"columns": {str(i): "text" for i in range(65)}},
                   {"rows": [{**table["rows"][0], "facility": tagged}]},
                   {"rows": [{"code": "000042"}]}):
        require(not check.is_valid({**tagged, "value": {**table, **change}}),
                f"invalid lookup structure accepted: {change.keys()}")
    print("OPENAPI_TABLE_OK external lookup, scalar cells and typed binding negatives")
    package = published["request:v2"]
    manifest = package["manifest"]
    require([published["request"]["manifest"]["package_version"], manifest["package_version"]] == [1, 2],
            "expected verified form-free and form-bearing packages")
    unknown = {**package, "manifest": {**manifest, "package_version": 3}}
    schema = doc["components"]["schemas"]["RevisionPackage"]
    require(not validator(doc, schema).is_valid(unknown), "unknown package version accepted")
    print("OPENAPI_PACKAGES_OK verified v1/v2 requests, version/form mismatches and unknown version")
    for kind, template_version in (("rows", 3), ("rich", 4)):
        for suffix, version in (("", 1), ("_form", 2)):
            request = published[f"request:{kind}{suffix}"]
            meta = request["manifest"]
            require((meta["package_version"], meta["template_schema_version"]) == (version, template_version),
                    f"{kind}: template and package versions must be independent")
            for field, unsupported in (("template_schema_version", 5), ("package_version", 3)):
                bad = {**request, "manifest": {**meta, field: unsupported}}
                require(not validator(doc, schema).is_valid(bad), f"accepted unsupported {field}")
    print("OPENAPI_ROWS_OK schema 3, packages 1 and 2, typed rows and ZPL")
    print("OPENAPI_RICH_TEXT_OK schema 4, packages 1 and 2, explicit and fallback fonts, ZPL")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--standard", type=Path, help="offline copy of " + STANDARD)
    args = parser.parse_args()
    if args.standard:
        data = args.standard.read_bytes()
    else:
        with urlopen(STANDARD, timeout=20) as response:
            data = response.read()
    require(hashlib.sha256(data).hexdigest() == SHA256, "unexpected OAI schema digest")
    doc = json.loads((SERVICE / "openapi.json").read_bytes(), object_pairs_hook=unique)
    Draft202012Validator(json.loads(data)).validate(doc)
    check_refs(doc, doc)
    for schema in doc["components"]["schemas"].values():
        Draft202012Validator.check_schema(schema)
    root = SERVICE / "src"
    sources = {p.relative_to(root).with_suffix("").as_posix().removesuffix("/mod"):
               p.read_text(encoding="utf-8") for p in root.rglob("*.rs")}
    actual = routes(sources)
    ops = operations(doc, actual)
    with tempfile.TemporaryDirectory() as work:
        path = Path(work) / "wire.json"
        subprocess.run(["cargo", "test", "--locked", "--lib", "api::openapi::wire_samples"],
                       cwd=SERVICE, env={**os.environ, "VELLUM_OPENAPI_SAMPLES": str(path)}, check=True)
        samples = json.loads(path.read_bytes())
        print(f"OPENAPI_SERDE_OK api::openapi::wire_samples ({len(samples)} operations)")
    wire(doc, ops, samples)
    controls(doc, sources, ops, samples)
    print(f"OPENAPI_VALIDATION_OK {doc['openapi']}: {len(actual)} operations; OAI schema, wire samples, "
          "nested merges and controls (method, extra route, handler swap, unreachable route, invalid bodies) passed")


if __name__ == "__main__":
    main()

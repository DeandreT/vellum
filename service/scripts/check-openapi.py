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
    "browserIdentity": "browser_identity::attach",
    "health": "|| async { StatusCode::NO_CONTENT }",
    "publishRevision": "publish",
    "submitJob": "submit",
    "jobStatus": "job_status",
    "recordDisposition": "disposition::record",
    "releaseSnapshot": "snapshot",
    "createCandidate": "candidate",
    "transitionRelease": "transition",
    "approvalChallenge": "approval::challenge",
    "downloadPackage": "package::download",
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
    "recordReceipt": "agent::routes::receipt",
    "prepareOffline": "offline::operator_routes::prepare::job",
    "checkoutOffline": "offline::agent_routes::checkout",
    "offlineReceipt": "offline::agent_routes::receipt",
    "changeIdentity": "administration::routes::change_identity",
    "fleetInventory": "administration::routes::fleet::inventory",
    "exportTenantAudit": "administration::routes::export_tenant",
    "exportSiteAudit": "administration::routes::export_site",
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


def on_listener(text, offset, surface):
    branch = re.search(
        rf"(?ms)^    if matches!\(surface, Surface::Local \| Surface::{surface}\) {{\n.*?^    }}",
        text,
    )
    return branch and branch.start() < offset < branch.end()


def routes(sources):
    # All service routers use literal paths and Axum method constructors.
    # Scan child modules too, not just calls in api::router. Refuse unfamiliar
    # dispatch syntax rather than silently losing an operation.
    found = {}
    pending = [("api", "router")]
    if "main" in sources:
        # This optional route is attached to the completed human router, not
        # to the shared Api | Local branch. Keep the synthetic router probes independent.
        main = " ".join(function(sources["main"], "main").split())
        for part in (
            'let surface = if mode == "agent" { Surface::Agent } else { Surface::Api };',
            'browser_identity::configured(surface, tenant, audience, || { env::var("VELLUM_ENTRA_SPA_CLIENT_ID") })?',
            'env::var_os("VELLUM_STUDIO_DIST").map(PathBuf::from)',
            'let has_studio = studio.is_some();',
            'let routes = browser_identity::attach(routes, identity, has_studio); axum::serve(listener, routes)',
        ):
            require(part in main, f"review browser identity wiring: {part}")
        pending.append(("api/browser_identity", "attach"))
    visited = set()
    while pending:
        name, builder = pending.pop()
        require((name, builder) not in visited, f"duplicate router merge: {name}::{builder}")
        visited.add((name, builder))
        text = function(sources[name], builder)
        text = re.sub(r"(?m)^\s*//.*$", "", text)
        for merge in re.finditer(r"\.\s*merge\s*\(", text):
            child = re.match(r"\s*(super::)?(\w+)::(routes|operator_routes|agent_routes)\(\s*\)\s*,?\s*\)",
                             text[merge.end():])
            require(child, f"{name}: update discovery for nonstandard merge")
            module = (name.rpartition("/")[0] + "/" if child[1] else "") + child[2]
            if module == "offline":
                # Both builders live in offline/mod.rs. A swap between the
                # two rustfmt-delimited branches preserves every path and verb.
                surface = {"operator_routes": "Api", "agent_routes": "Agent"}.get(child[3])
                require(name == "api" and on_listener(text, merge.start(), surface),
                        f"offline::{child[3]} must be on Surface::{surface}")
            candidates = [key for key in (module, f"{module}/routes") if key in sources]
            routers = [key for key in candidates if re.search(rf"\bfn {child[3]}\s*\(", sources[key])]
            require(len(routers) == 1, f"{name}: cannot resolve {module}::{child[3]}: {routers}")
            pending.append((routers[0], child[3]))
        for call in re.finditer(r"\.\s*(route|route_service|nest|nest_service)\s*\(", text):
            if (name, builder) == ("api/browser_identity", "attach"):
                route = re.match(r'\s*"([^"]+)"\s*,\s*get\(\s*move \|\| async move \{', text[call.end():])
                require(call[1] == "route" and route, "review optional Studio GET")
                item = (route[1], "get")
                require(item not in found, f"duplicate Axum operation: {item}")
                found[item] = "browser_identity::attach"
                continue
            route = re.match(r'\s*"([^"]+)"\s*,\s*([a-z]+)\s*\(([^()]*)\)'
                             r'(\.layer\(map_response\(no_store\)\)|\.layer\(DefaultBodyLimit::max\((?:4096|32 \* 1024)\)\))?'
                             r'\s*,?\s*\)', text[call.end():])
            require(call[1] == "route" and route and route[2] in METHODS,
                    f"{name}: unsupported router expression: {text[call.start():call.start()+90]}")
            item = (route[1], route[2])
            require(item not in found, f"duplicate Axum operation: {item}")
            # Publish and submit explicitly return different statuses for
            # admission and replay. Check the actual branches, not just samples.
            handler = route[3].strip()
            layers = {
                ("release/lookup", "get", "context"): ".layer(map_response(no_store))",
                ("administration", "post", "change_identity"): ".layer(DefaultBodyLimit::max(4096))",
                ("release/routes", "post", "transition"): ".layer(DefaultBodyLimit::max(32 * 1024))",
                ("release/routes", "post", "approval::challenge"): ".layer(DefaultBodyLimit::max(32 * 1024))",
            }
            require(route[4] == layers.get((name, route[2], handler)), f"{item}: unexpected or missing layer")
            # Keep both the listener-specific router and handler namespace:
            # connected and offline receipts have the same local function name.
            found[item] = (f"{name}::{builder}::{handler}"
                           if name in {"offline", "administration"} or handler == "receipt" else handler)
            if handler == "disposition::record":
                require(name == "api" and on_listener(text, call.start(), "Api"),
                        "disposition must be on the human listener")
            if handler in {"publish", "submit", "seed_counter", "reprint_job", "prepare::job",
                           "disposition::record"}:
                module, target = {"prepare::job": ("offline/prepare", "job"),
                                  "disposition::record": ("api/disposition", "record")}.get(handler, (name, handler))
                body = function(sources[module], target)
                codes = {HTTPStatus[status].value for status in
                         re.findall(r"StatusCode::([A-Z_]+)", body)}
                require(codes == {200, 201}, f"{handler}: review replay statuses {codes}")
    for name in sources.keys() - {module for module, _ in visited}:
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
            if name in ("submitJob", "claimAttempt", "reprintJob", "prepareOffline", "recordDisposition"):
                expected.add(("header", "Idempotency-Key"))
            if name in ("exportSiteAudit", "exportTenantAudit"):
                expected.update({("query", "from"), ("query", "to")})
                require({p["name"] for p in params if p["in"] == "query"} ==
                        {"from", "to", "after_time", "after_event"}, f"{name}: wrong audit query")
            if name == "fleetInventory":
                require([p["name"] for p in params if p["in"] == "query"] == ["after"], "fleet cursor")
            require(keys == expected, f"{name}: required parameters {keys} != {expected}")
            security = [{"Human": []}]
            if path.startswith("/v1/agent/"):
                security = [{"Agent": [], "AgentCertificate": []}]
                servers = doc["paths"]["/v1/agent/claims"]["servers"]
                require(servers and servers != doc["servers"] and entry.get("servers") == servers
                        and op.get("servers", servers) == servers,
                        f"{name}: must target the dedicated agent listener")
            elif path == "/healthz":
                security = []
            elif name == "browserIdentity":
                security = []
                require(path == "/v1/browser-identity" and method == "get" and not params
                        and "requestBody" not in op and "servers" not in entry and "servers" not in op,
                        "browser identity must use the human API origin without input")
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


def fleet_projection(samples):
    # Inventory.items are untyped JSON built in SQL, not Rust DTOs. Check the
    # projected keys against the samples, including fields added to a row.
    sql = (SERVICE / "src/administration/fleet.sql").read_text(encoding="utf-8")
    rows = re.findall(r"jsonb_build_object\(\s*'kind',\s*'(\w+)'(.*?)\)\s+(?:AS item\s+)?FROM ", sql, re.S)
    projected = {kind: {"kind", *re.findall(r",\s*'(\w+)'\s*,", fields)}
                 for kind, fields in rows}
    expected = {row["kind"]: set(row) for row in samples["fleetInventory"]["200"]["items"]}
    require(projected == expected and len(rows) == len(expected), "fleet SQL item keys differ from samples")


def release_wire(doc, ops, sources):
    download = ops["downloadPackage"]
    response = download["responses"]["200"]
    require(set(response["content"]) == {"application/octet-stream"}, "expected raw package")
    number = next(p for p in download["parameters"] if p.get("name") == "number")
    require(number["schema"]["format"] == "int64", "package version path must be i64")
    source = function(sources["release/routes/package"], "download")
    require("application/octet-stream" in source and "RevisionPackage::reopen(" in source,
            "review package download encoding and verification")
    for key in ("Content-Disposition", "X-Vellum-Revision-Id", "X-Vellum-Revision-Number",
                "X-Vellum-Package-Sha256"):
        require(response["headers"][key]["required"] and f'"{key.lower()}"' in source,
                f"package header mismatch: {key}")
    require("StatusCode::CREATED" in function(sources["release/routes/approval"], "challenge"),
            "challenge creation status changed")
    for name in ("approvalChallenge", "transitionRelease"):
        limit = resolve(doc, ops[name]["responses"]["413"])
        require("32768" in limit["description"] and "text/plain" in limit["content"],
                f"{name}: expected 32 KiB limit")


def wire(doc, ops, samples):
    fleet_projection(samples)
    browser = ops["browserIdentity"]["responses"]
    require(set(browser) == {"200"}, "only configured browser identity has a response")
    cache = resolve(doc, browser["200"]["headers"]["Cache-Control"])
    require(cache["required"] and cache["schema"]["const"] == "no-store", "browser identity cache")
    check = validator(doc, browser["200"]["content"]["application/json"]["schema"])
    identity = samples["browserIdentity"]["200"]
    require(not check.is_valid({**identity, "client_secret": "synthetic"}), "private identity field accepted")
    for key in ("tenant", "audience", "client_id"):
        require(not check.is_valid({**identity, key: "invalid"}), f"browser identity {key} must be a UUID")
        require(not check.is_valid({k: v for k, v in identity.items() if k != key}), f"missing {key} accepted")
    require("410" not in ops["lookupOrder"]["responses"], "expiry applies only at submission")
    for name, status, errors in (
        ("lookupOrder", "409", {"stale_publication"}),
        ("submitJob", "409", {"conflict", "stale_publication", "idempotency_conflict"}),
        ("submitJob", "410", {"lookup_expired"}),
    ):
        actual = {body["error"] for case, body in samples[name].items()
                  if case.partition(":")[0] == status}
        require(actual == errors, f"{name} {status}: unexpected wire errors {actual}")
        response = resolve(doc, ops[name]["responses"][status])
        check = validator(doc, response["content"]["application/json"]["schema"])
        for error in {"conflict", "stale_publication", "idempotency_conflict", "lookup_expired"} - errors:
            require(not check.is_valid({"error": error}), f"{name} {status} accepted {error}")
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
    for name in ("health", "claimAttempt", "recordReceipt", "offlineReceipt"):
        require("content" not in ops[name]["responses"]["204"], f"{name}: expected empty 204")
    require("application/octet-stream" in ops["attemptPayload"]["responses"]["200"]["content"],
            "payload must be raw bytes")


def controls(doc, sources, ops, samples):
    api = sources["api"]
    agent = sources["agent"]
    lookup = sources["release/lookup"]
    admin = sources["administration"]
    release = sources["release/routes"]
    for handler in ("approval::challenge", "transition"):
        layered = f"post({handler}).layer(DefaultBodyLimit::max(32 * 1024))"
        try:
            routes(sources | {"release/routes": release.replace(layered, f"post({handler})")})
        except ValueError:
            continue
        raise ValueError(f"{handler}: missing decision body limit went undetected")
    swapped = (api.replace("offline::operator_routes()", "offline::tmp()")
               .replace("offline::agent_routes()", "offline::operator_routes()")
               .replace("offline::tmp()", "offline::agent_routes()"))
    try:
        routes(sources | {"api": swapped})
    except ValueError:
        pass
    else:
        raise ValueError("swapped offline listeners went undetected")
    actual = routes(sources)
    for path, entry in doc["paths"].items():
        if not path.startswith("/v1/agent/offline/"):
            continue
        missing = {key: value for key, value in entry.items() if key != "servers"}
        for bad in (missing, entry | {"servers": doc["servers"]}):
            try:
                operations(doc | {"paths": doc["paths"] | {path: bad}}, actual)
            except ValueError:
                continue
            raise ValueError(f"{path}: missing or incorrect server went undetected")
    for replacement in ("", ".layer(DefaultBodyLimit::max(8192))"):
        try:
            routes(sources | {"administration": admin.replace(".layer(DefaultBodyLimit::max(4096))",
                                                               replacement)})
        except ValueError:
            continue
        raise ValueError("identity body limit drift undetected")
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
        "wrong disposition handler": {"api": api.replace("post(disposition::record)", "post(submit)")},
        "wrong download handler": {"release/routes": release.replace("get(package::download)", "get(snapshot)")},
        "missing agent router": {"api": api.replace(".merge(offline::agent_routes())", "")},
        "missing operator router": {"api": api.replace(".merge(offline::operator_routes())", "")},
        "wrong qualified handler": {"administration": admin.replace("get(fleet::inventory)", "get(inventory)")},
        "wrong receipt handler": {"offline": sources["offline"].replace("put(receipt)", "put(agent::receipt)")},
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
    submit = ops["submitJob"]["requestBody"]["content"]["application/json"]["schema"]
    for field, value in (("counter_id", leaked["lookup_id"]), ("candidate_ordinal", 1), ("serial", "001")):
        require(not validator(doc, schema).is_valid({**samples["lookupOrder"]["200"], field: value}),
                f"lookupOrder 200 exposed {field}")
        require(not validator(doc, submit).is_valid({**samples["submitJob"]["request:lookup"], field: value}),
                f"lookup submission accepted {field}")
    presented = samples["lookupOrder"]["200:form"]
    form = presented["operator_form"]
    for extra in ({"variable": "order"}, {"value": "private"}, {"printer_id": "carton"}):
        private = {**form, "fields": [{**form["fields"][0], **extra}]}
        require(not validator(doc, schema).is_valid({**presented, "operator_form": private}),
                f"presentation accepted private or routing fields: {extra.keys()}")
    signed = samples["transitionRelease"]["request:signed"]
    proof = signed["approval"]
    require(proof["challenge_id"] == samples["approvalChallenge"]["201"]["challenge_id"],
            "signed transition does not reference the issued challenge")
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
    disposition = samples["recordDisposition"]["request"]
    confirmed = samples["jobStatus"]["200:confirmed_output"]
    negative = samples["jobStatus"]["200:confirmed_no_output"]
    cases = [
        ("DispositionRequest", {**disposition, "agent_outcome": "captured"}),
        ("DispositionRequest", {**disposition, "finding": "accepted"}),
        ("DispositionRequest", {**disposition, "evidence_ref": " "}),
        ("DispositionRequest", {**disposition, "evidence_ref": "case:12\n"}),
        ("DispositionRequest", {**disposition, "evidence_ref": "x" * 501}),
        ("Finding", {**confirmed["disposition"], "previous_disposition_id": None}),
        ("JobStatus", {**confirmed, "agent_outcome": "captured"}),
        ("JobStatus", {**confirmed, "state": "confirmed_output"}),
        ("JobStatus", {**negative, "reprint_eligible": True}),
        ("JobStatus", {**negative, "can_reprint": True}),
        ("JobStatus", {**confirmed, "can_record_disposition": True}),
        ("JobStatus", {k: v for k, v in confirmed.items() if k != "attempt_id"}),
        ("Change", {**signed, "action": "reject"}),
        ("Change", {**signed, "approval": {**proof, "signature": "A" * 128}}),
        ("Change", {**signed, "approval": {**proof, "signature": "a" * 126}}),
        ("ChallengeRequest", {**samples["approvalChallenge"]["request"], "approval": proof}),
        ("Lookup", {**presented, "operator_form": None}),
        ("Lookup", {**presented, "operator_form": {**form, "fields": []}}),
        ("IdentityChange", {**samples["changeIdentity"]["request"], "role": "identity_admin"}),
        ("IdentityChange", {**samples["changeIdentity"]["request"], "operation": "Role"}),
        ("FleetItem", {**samples["fleetInventory"]["200"]["items"][0], "principal": leaked["label_id"]}),
        ("TenantAudit", samples["exportSiteAudit"]["200"]),
        ("SiteAudit", samples["exportTenantAudit"]["200"]),
        ("OfflineBatch", {**samples["prepareOffline"]["request"]["production"], "copies_per_serial": 2}),
        ("OfflineBatch", {**samples["prepareOffline"]["request"]["production"], "queue_sequence": 1}),
        ("CheckoutRequest", {**samples["checkoutOffline"]["request"], "journal_id": "00000000-0000-0000-0000-000000000000"}),
        ("OfflineReceipt", samples["recordReceipt"]["request"]),
        ("Receipt", samples["offlineReceipt"]["request"]),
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
    release_wire(doc, ops, sources)
    with tempfile.TemporaryDirectory() as work:
        path = Path(work) / "wire.json"
        subprocess.run(["cargo", "test", "--locked", "--lib", "api::openapi::wire_samples"],
                       cwd=SERVICE, env={**os.environ, "VELLUM_OPENAPI_SAMPLES": str(path)}, check=True)
        samples = json.loads(path.read_bytes())
        print(f"OPENAPI_SERDE_OK api::openapi::wire_samples ({len(samples)} operations)")
    wire(doc, ops, samples)
    controls(doc, sources, ops, samples)
    print(f"OPENAPI_VALIDATION_OK {doc['openapi']}: {len(actual)} operations; OAI schema, wire samples, "
          "fleet SQL, nested and split routers, listener swaps, agent servers, method layers, "
          "handler swaps, reachability and invalid bodies passed")


if __name__ == "__main__":
    main()

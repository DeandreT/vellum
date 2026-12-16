"""Check the shipped OpenAPI document against the OAI schema, Axum and Serde."""

import argparse
import base64
import copy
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
REVIEW_FIXTURES = SERVICE.parent / "crates/label-review/fixtures"
# Exact public spellings, independent of Axum and the generated wire samples.
REVIEW = {
    "inspectLabel": ("Inspect", "label-inspections", "inspect-badge"),
    "previewLabel": ("Preview", "label-previews", "preview-badge"),
    "verifyLabel": ("Verify", "label-verifications", "verify-disabled-seats"),
}
REVIEW_ERRORS = {
    "400": "invalid_request", "401": "unauthenticated", "403": "forbidden", "404": "not_found",
    "409": "conflict", "413": "invalid_request", "415": "invalid_request", "422": "invalid_request",
    "429": "review_busy", "503": "unavailable",
}
STANDARD = "https://spec.openapis.org/oas/3.1/schema/2025-09-15"
SHA256 = "d0a3955182364c7b5fdebfd0583ecad259a870b4a2fe86a1b0fe8785f8224fed"
METHODS = {"get", "put", "post", "delete", "options", "head", "patch", "trace"}
HANDLERS = {
    "browserIdentity": "browser_identity::attach",
    "inspectLabel": "analysis::routes::inspect_label",
    "previewLabel": "analysis::routes::preview_label",
    "verifyLabel": "analysis::routes::verify_label",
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
            if module == "analysis":
                require(name == "api" and child[3] == "routes" and on_listener(text, merge.start(), "Api"),
                        "analysis::routes must be on Surface::Api and Local only")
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
                           if name in {"offline", "administration", "analysis"} or handler == "receipt" else handler)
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


def review_operation(doc, path, method, name, entry, op):
    kind, suffix, _ = REVIEW[name]
    require(path == f"/v1/tenants/{{tenant}}/{suffix}" and method == "post",
            f"{name}: wrong path or method")
    require("servers" not in entry and "servers" not in op and "parameters" not in entry
            and op["parameters"] == [{"$ref": "#/components/parameters/Tenant"}],
            f"{name}: use only the human API and tenant path parameter")
    body = op["requestBody"]
    require(body["required"] and set(body["content"]) == {"application/json"},
            f"{name}: expected a required JSON body")
    request = body["content"]["application/json"]
    require(request["schema"] == {"$ref": f"#/components/schemas/{kind}Request"},
            f"{name}: unexpected request type")
    responses = op["responses"]
    require(set(responses) == {"200", *REVIEW_ERRORS}, f"{name}: review response statuses")
    # These share an error code, not causes or retry semantics. In particular,
    # the operation must point to the response that declares the review limits.
    for status, suffix in (("400", "BadInput"), ("413", "TooLarge"), ("415", "MediaType"), ("422", "Invalid")):
        require(responses[status] == {"$ref": f"#/components/responses/Review{suffix}"},
                f"{name} {status}: unexpected invalid-request response")
    for status, ref in responses.items():
        response = resolve(doc, ref)
        require(set(response["content"]) == {"application/json"}, f"{name} {status}: JSON only")
        headers = response["headers"]
        cache = resolve(doc, headers["Cache-Control"])
        require(cache["required"] and cache["schema"]["const"] == "no-store",
                f"{name} {status}: missing no-store")
        if status in {"401", "429"}:
            header, expected = ("WWW-Authenticate", "Bearer") if status == "401" else ("Retry-After", 1)
            require(headers[header]["required"] and headers[header]["schema"]["const"] == expected,
                    f"{name} {status}: wrong {header}")
        schema = response["content"]["application/json"]["schema"]
        if status == "200":
            require(schema == {"$ref": f"#/components/schemas/{kind}Response"},
                    f"{name}: unexpected result type")
        else:
            require(resolve(doc, schema)["properties"]["error"]["const"] == REVIEW_ERRORS[status],
                    f"{name} {status}: wrong error code")


def operations(doc, actual):
    require(doc["openapi"] == "3.1.1", "expected the reviewed OpenAPI 3.1.1 dialect")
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
            if name in REVIEW:
                review_operation(doc, path, method, name, entry, op)
    require(declared.keys() == HANDLERS.keys(),
            f"unexpected operation roster: {declared.keys() ^ HANDLERS.keys()}")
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


def review_fixture(name):
    return json.loads((REVIEW_FIXTURES / (name + ".json")).read_bytes(), object_pairs_hook=unique)


def mutate(body, pointer, member, value):
    parent = body
    for key in pointer.split("/")[1:]:
        parent = parent[int(key)] if isinstance(parent, list) else parent[key]
    parent[member] = value


def translation_digests(doc):
    # The wire probe compares each vector with the typed serializer byte for byte.
    # Check the published input, UTF-8 string and lowercase hash independently here.
    schema = doc["components"]["schemas"]["TranslationDocument"]
    vectors = schema["x-vellum-digest-vectors"]
    templates = {"template", "linked_template"}
    require(set(vectors) == templates | {"thermal", "mapped_thermal"}, "missing translation digest vectors")
    require(vectors["linked_template"]["input"] == review_fixture("inspect-linked")["source"],
            "linked document fixture drift")
    check = validator(doc, schema)
    for name, vector in vectors.items():
        document = vector["input"]
        canonical = vector["canonical_utf8"].encode("utf-8")
        normalized = json.loads(canonical, object_pairs_hook=unique)
        check.validate(document)
        check.validate(normalized)
        require(document["kind"] == normalized["kind"] == ("template" if name in templates else "thermal"),
                f"{name}: digest example kind")
        require(hashlib.sha256(canonical).hexdigest() == vector["document_sha256"],
                f"{name}: incorrect typed document hash")
        naive = json.dumps(document, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode("utf-8")
        require(hashlib.sha256(naive).hexdigest() != vector["document_sha256"],
                f"{name}: not a control against naive key sorting")
        order = schema["x-vellum-member-order"]
        key = "TemplateSource" if name in templates else "ThermalSource"
        require(list(normalized) == [k for k in order[key] if k in normalized], f"{name}: root order drift")
        if name in templates:
            template = normalized["template"]
            for key, obj in (("LabelTemplate", template), ("LabelStock", template["stock"]),
                             ("LabelStock.margins", template["stock"]["margins"])):
                require(list(obj) == [k for k in order[key] if k in obj], f"{key}: member order drift")
            if name == "linked_template":
                digest, font = next(iter(template["fonts"].items()))
                require(list(font) == order["LabelLinkedFont"]
                        and list(font["identity"]) == order["LabelFontIdentity"]
                        and font["identity"]["sha256"] == digest, "linked face order or key drift")
                uses = template["font_uses"]
                require(all(list(u) == order["LabelFontUse"] for u in uses)
                        and uses[0]["symbol_slot"] is None and uses[0]["meaning"] is None
                        and uses[1]["digest"] is None and uses[1]["symbol_slot"] == 65,
                        "font use order or explicit null drift")
        else:
            require(list(normalized["tokens"]) == sorted(document.get("tokens", {})), f"{name}: token order drift")


def review_contract(doc, ops, sources):
    translation_digests(doc)
    schemas = doc["components"]["schemas"]
    scheme = doc["components"]["securitySchemes"]["Human"]
    require(scheme["type"] == "http" and scheme["scheme"] == "bearer", "expected human bearer auth")
    require(schemas["ReviewStrict"]["default"] is True
            and schemas["PreviewRequest"]["properties"]["data"]["default"] == {}
            and schemas["PreviewRequest"]["properties"]["target"]["default"] == {"format": "png", "dpi": 203},
            "review request defaults changed")
    require(schemas["ReviewSource"]["x-vellum-access"] == {
        "inline": {"scope": "Labels.Analyze", "tenantMembership": "analyze"},
        "stored_version": {"scope": "Releases.Review", "labelGrant": "reviewer", "controlledTenant": True},
    }, "inline and stored authorization must remain separate")
    analysis = sources["analysis"]
    execute = re.sub(r"\s+", "", function(analysis, "execute"))
    require("ifletSome(pin)=review.source().stored_version(){letsnapshot=Snapshot::pinned(" in execute
            and "pin.label_id,pin.revision_number,&pin.package_sha256" in execute
            and "}else{human(app,&headers,tenant,Scope::Analyze).await?;None}" in execute
            and 'Scope::Analyze => "analyze"' in function(sources["api"], "human")
            and 'Self::Analyze => "Labels.Analyze"' in sources["auth"]
            and '("Releases.Review", Role::Reviewer)' in sources["auth"],
            "review source authorization drift")
    retained = sources["release/review"]
    for term in ("if !scopes.contains(&Role::Reviewer)", "rr.role = 'reviewer'", "t.controlled_releases",
                 "l.candidate_stage = 'in_review'", "l.published_number", "l.retain_history",
                 "retained_publications", "snapshot.revision.package_sha256 != expected", "ResolvedVersion::reopen("):
        require(term in retained, f"stored version eligibility or pin drift: {term}")
    for name, (kind, _, fixture) in REVIEW.items():
        handler = HANDLERS[name].split("::")[-1]
        body = function(analysis, handler)
        require(f'"{name}"' in body and f".map(Review::{kind})" in body
                and f"{handler}_with(&request," in analysis, f"{name}: wrong typed dispatch")
        media = ops[name]["requestBody"]["content"]["application/json"]
        require(media["example"] == review_fixture(fixture), f"{name}: example and shared fixture drift")
        validator(doc, media["schema"]).validate(media["example"])
    for schema, kind in (("StoredVersion", "stored"), ("ThermalSource", "thermal"),
                         ("TranslationSource", "translation")):
        require(schemas[schema]["examples"] == [review_fixture("inspect-" + kind)["source"]],
                f"{kind} source example drift")
    roles = schemas["IdentityChange"]["oneOf"][0]["properties"]["role"]["enum"]
    require(set(roles) == {"operate", "publish", "analyze"}, "unexpected assignable tenant role")
    require(review_fixture("verify-disabled-seats")["suite"] == review_fixture("suite-seats"),
            "the disabled-detail design must run the unchanged portable suite")
    for schema in schemas.values():
        for example in schema.get("examples", []):
            validator(doc, schema).validate(example)
    for name, field, tags in (
        ("ReviewSource", "kind", {"template", "package", "thermal", "translation", "stored_version"}),
        ("TranslationDocument", "kind", {"template", "thermal"}),
        ("PreviewResponse", "status", {"rendered", "blocked"}),
    ):
        schema = schemas[name]
        mapping = {resolve(doc, branch)["properties"][field]["const"]: branch["$ref"]
                   for branch in schema["oneOf"]}
        require(len(schema["oneOf"]) == len(tags) and mapping.keys() == tags
                and schema["discriminator"] == {"propertyName": field, "mapping": mapping},
                f"{name}: incomplete or incorrect discriminator mapping")
        for branch in schema["oneOf"]:
            variant = resolve(doc, branch)
            require(field in variant["required"] and variant["additionalProperties"] is False,
                    f"{name}: expected a closed tagged union")
    # These document mutations are also rejected by Rust Serde + request validation.
    for name, pointer, member, value in review_fixture("invalid-contracts"):
        bad = review_fixture(name)
        mutate(bad, pointer, member, value)
        op = ops[name.split("-")[0] + "Label"]
        schema = op["requestBody"]["content"]["application/json"]["schema"]
        require(not validator(doc, schema).is_valid(bad), f"accepted {name}: {pointer}/{member}")


def projection(actual, expected, path):
    # Compare only published fields. Never normalize away missing or reordered rows.
    if isinstance(expected, dict):
        require(isinstance(actual, dict) and actual.keys() >= expected.keys(), f"missing fields at {path}")
        for key, subset in expected.items():
            projection(actual[key], subset, f"{path}/{key}")
    elif isinstance(expected, list):
        require(isinstance(actual, list) and len(actual) == len(expected), f"wrong count at {path}")
        for index, subset in enumerate(expected):
            projection(actual[index], subset, f"{path}/{index}")
    else:
        require(actual == expected, f"unexpected result at {path}")


def review_font_wire(doc, samples):
    schemas = doc["components"]["schemas"]
    inspect = samples["inspectLabel"]
    require(inspect["request:linked"] == review_fixture("inspect-linked"), "linked input drift")
    expected = review_fixture("expected")["inspect-linked.json"]
    projection(inspect["200:linked"], expected, "linked")
    vector = schemas["TranslationDocument"]["x-vellum-digest-vectors"]["linked_template"]
    normalized = json.loads(vector["canonical_utf8"], object_pairs_hook=unique)
    require(inspect["request:normalized-linked"]["source"] == normalized,
            "font use omission and null normalization drift")
    require(inspect["200:translated-linked"]["identity"]["translation"]["document_sha256"]
            == vector["document_sha256"], "translation font identity drift")
    for name, pointer in (("linked", "/source/template/fonts"),
                          ("translated-linked", "/source/translation/document/template/fonts")):
        for op in REVIEW:
            report = samples[op]["200:" + name]
            require(report["identity"]["template_sha256"] == expected["identity"]["template_sha256"],
                    f"{name}: template identity changed across operations")
            require(report["diagnostics"] == [{"code": "linked_font", "stage": "source", "severity": "error",
                                              "pointer": pointer, "location": {}}],
                    f"{op}: expected a sanitized link diagnostic")
            if op == "verifyLabel":
                case = report["cases"][0]
                require(report["verdict"] == case["verdict"] == "inconclusive"
                        and case["render_status"] == "blocked" and "output" not in case and not case["evidence"],
                        f"{name}: link was treated as output evidence")
            else:
                require(report["status"] == "blocked" and "preview" not in report and "output" not in report,
                        f"{op}: accepted a workstation-dependent design")
    for name, code, status, severity in (
        ("unresolved", "unresolved_font", "blocked", "error"),
        ("monospace", "font_substitution", "blocked", "error"),
        ("exploratory", "font_substitution", "ready", "warning"),
    ):
        report = inspect["200:" + name]
        require(report["status"] == status and report["diagnostics"] == [{
            "code": code, "stage": "source", "severity": severity,
            "pointer": "/source/template/font_uses/0", "location": {},
        }], f"{name}: incorrect font requirement handling")
    check = validator(doc, schemas["LabelFontUse"])
    usage = normalized["template"]["font_uses"][0]
    for field in ("object", "requested", "weight", "italic", "specialized", "monospace"):
        require(not check.is_valid({k: v for k, v in usage.items() if k != field}),
                f"missing font use {field} accepted")
    check.validate({**usage, "weight": 65535, "symbol_slot": 4294967295})
    uses = schemas["LabelTemplate"]["properties"]["font_uses"]
    require(uses["maxItems"] == 4096 and uses["default"] == [], "wrong native font use limit or default")
    link = next(iter(normalized["template"]["fonts"].values()))
    font = validator(doc, schemas["LabelFont"])
    font.validate({**link, "substitute": True})
    require(not font.is_valid({"identity": link["identity"]})
            and not font.is_valid({**link, "name": "Alias", "data": "YWJj"}),
            "ambiguous or incomplete font source accepted")
    require(not validator(doc, schemas["LabelTemplate"]).is_valid({**normalized["template"], "font_uses": [usage] * 4097}),
            "oversized font use array accepted")


def review_wire(doc, ops, samples):
    review_font_wire(doc, samples)
    expected = review_fixture("expected")
    for name, (kind, _, fixture) in REVIEW.items():
        cases = samples[name]
        require(cases["request"] == review_fixture(fixture), f"{name}: unexpected wire input")
        projection(cases["200"], expected[fixture + ".json"], fixture)
        success = ops[name]["responses"]["200"]["content"]["application/json"]
        example, key = ("badge", "200") if name == "inspectLabel" else ("unreadable", "200:unreadable")
        published = success["examples"][example]["value"]
        if example == "unreadable":
            examples = doc["components"]["schemas"][kind + "Request"]["examples"]
            requests = [cases["request:unreadable"]]
            if name == "verifyLabel":
                requests.append(cases["request:mixed"])
            require(examples == requests, f"{name}: example request drift")
        validator(doc, success["schema"]).validate(published)
        # Builds may override the package version. Everything else, including the
        # digests and one-based positions, is checked against the actual engine.
        identity = published["identity"] | {"engine_version": cases[key]["identity"]["engine_version"]}
        require(cases[key] == published | {"identity": identity}, f"{name}: 200 example drift")
        for status, code in REVIEW_ERRORS.items():
            response = resolve(doc, ops[name]["responses"][status])
            media = response["content"]["application/json"]
            check = validator(doc, media["schema"])
            require(cases[status] == {"error": code} and media.get("example", cases[status]) == cases[status],
                    f"{name}: wrong {status} body")
            for bad in ({}, {"error": "other"}, {"error": code, "details": "unexpected"}):
                require(not check.is_valid(bad), f"{name}: {status} accepted a different error shape")
        check = validator(doc, doc["components"]["schemas"][kind + "Response"])
        for bad in ({**cases["200"], "data": {}}, {**cases["200"], "identity": None},
                    {**cases["200"], "diagnostics": [{"code": "unknown"}]}):
            require(not check.is_valid(bad), f"{name}: invalid report accepted")
    inspect = samples["inspectLabel"]
    for name in ("thermal", "translation"):
        projection(inspect[f"200:{name}"], expected[f"inspect-{name}.json"], name)
    require({case["identity"]["source_kind"] for key, case in inspect.items() if key.startswith("200")}
            == {"template", "package", "thermal", "translation", "stored_version"}, "inspection source coverage")
    preview = samples["previewLabel"]
    for name in ("200", "200:zpl"):
        image = preview[name]["preview"]
        png = base64.b64decode(image["bytes_base64"], validate=True)
        require(len(png) == image["content_length"] and hashlib.sha256(png).hexdigest() == image["content_sha256"],
                f"{name}: PNG digest or length drift")
        require(int.from_bytes(png[16:20], "big") == image["width_px"]
                and int.from_bytes(png[20:24], "big") == image["height_px"], "PNG dimensions")
    verify = samples["verifyLabel"]
    projection(verify["200:mixed"], expected["verify-badge.json"], "mixed")
    projection(verify["200:inactive"]["cases"][0]["checks"][0],
               doc["components"]["schemas"]["CheckResult"]["examples"][0], "inactive fragment")
    require(verify["200:unsupported"]["verdict"] == "inconclusive" and verify["200:pass"]["verdict"] == "pass",
            "unavailable evidence or successful verification drift")
    require([item["code"] for item in verify["200:selectors"]["cases"][0]["checks"]] == ["provided", "absent"],
            "positive selector coverage drift")
    require(samples["changeIdentity"]["request:analyze"]["role"] == "analyze", "missing analyze assignment sample")
    # Validate the actual operation, not just an isolated case data component.
    schemas = doc["components"]["schemas"]
    mixed = verify["request:mixed"]
    require(mixed == review_fixture("verify-badge"), "mixed verification request drift")
    envelope = validator(doc, ops["verifyLabel"]["requestBody"]["content"]["application/json"]["schema"])
    authoring = validator(doc, schemas["VerifyAuthoringRequest"])
    record = validator(doc, schemas["ReviewRecord"])
    strict_preview = validator(doc, ops["previewLabel"]["requestBody"]["content"]["application/json"]["schema"])
    seats = verify["request"]
    for ordinary in (seats, verify["request:pass"]):
        authoring.validate(ordinary)
    invalid = mixed["suite"]["cases"][2]["data"]
    require(invalid == {"guest": {"type": "text", "value": 42}}, "wrong scalar control drift")
    for data in (invalid, None, [], "not a record", False, 1, {"guest": {"type": "unknown"}}):
        sample = copy.deepcopy(mixed)
        sample["suite"]["cases"][2]["data"] = data
        envelope.validate(sample)
        require(not authoring.is_valid(sample) and not record.is_valid(data)
                and not strict_preview.is_valid({"source": mixed["source"], "data": data}),
                "malformed verification sample accepted as a typed record")
    cases = verify["200:mixed"]["cases"]
    require(cases[2]["render_status"] == "failed" and "output" not in cases[2]
            and any(d["code"] == "invalid_input" and d["pointer"] == "/suite/cases/2/data"
                    and d["location"].get("case_id") == "invalid" for d in cases[2]["diagnostics"])
            and all(cases[i]["render_status"] == "rendered" for i in (0, 3)),
            "malformed record isolation drift")
    table = copy.deepcopy(seats["suite"]["cases"][0]["data"]["tickets"])
    rows = table["value"]["rows"]
    for index in range(2, 257):
        rows.append({"id": {"type": "text", "value": str(index + 1)}, "seat": rows[0]["seat"]})
    over = copy.deepcopy(seats)
    over["suite"]["cases"][0]["data"] = {"tickets": table}
    require(not record.is_valid({"tickets": table}) and not envelope.is_valid(over),
            "review accepted 257 rows")
    rows.pop()
    require(record.is_valid({"tickets": table}) and envelope.is_valid(over), "review rejected 256 rows")
    for suffix, element_id, pointer, member, value in review_fixture("invalid-source-names"):
        bad = copy.deepcopy(inspect[f"request:inline:{suffix}"])
        element = next(e for e in bad["source"]["template"]["elements"] if e["id"] == element_id)
        mutate(element["content"], pointer, member, value)
        require(not validator(doc, schemas["InspectRequest"]).is_valid(bad),
                f"accepted invalid binding {suffix}: {pointer}/{member}")
    missing = preview["200:missing-column"]
    require(missing["status"] == "blocked" and any(d["code"] == "invalid_column" for d in missing["diagnostics"]),
            "well-formed lookup with unavailable column should block the preview")
    # Identical mutations must also fail typed deserialization in the Rust probe.
    for operation, sample, pointer, member, value in review_fixture("invalid-reports"):
        bad = copy.deepcopy(samples[operation][sample])
        mutate(bad, pointer, member, value)
        schema = ops[operation]["responses"]["200"]["content"]["application/json"]["schema"]
        require(not validator(doc, schema).is_valid(bad), f"accepted {operation} {sample}: {pointer}/{member}")
    # Semantics enforced by the engine, beyond simple DTO deserialization.
    negative = [
        ("PreviewResponse", {**preview["200:blocked"], "preview": preview["200"]["preview"]}),
        ("PreviewResponse", {**preview["200"], "output": preview["200:zpl"]["output"]}),
        ("PreviewImage", {**preview["200"]["preview"], "content_length": 2097153}),
        ("VerifyResponse", {**verify["200"], "verdict": "pass"}),
        ("VerifyResponse", {**verify["200:unsupported"], "verdict": "pass"}),
        ("VerifyResponse", {**verify["200:pass"], "target": {"format": "zpl", "dpi": 203}}),
        ("CaseResult", {**verify["200:pass"]["cases"][0], "render_status": "failed"}),
        ("ReviewLocation", {"source_row": 0}),
        ("VerificationSuite", {**seats["suite"], "cases": seats["suite"]["cases"] * 17}),
        ("VerificationSuite", {**seats["suite"], "requirements": seats["suite"]["requirements"] * 65}),
        ("ReviewRequirement", {k: v for k, v in seats["suite"]["requirements"][0].items() if k != "channel"}),
        ("TranslationDocument", inspect["request:package"]["source"]),
        ("TranslationDocument", inspect["request:stored"]["source"]),
    ]
    for suffix, version in (("rows_form", 2), ("rich_form", 3)):
        template = inspect[f"request:inline:{suffix}"]["source"]["template"]
        negative.append(("LabelTemplate", {**template, "schema_version": version}))
    for name, bad in negative:
        require(not validator(doc, doc["components"]["schemas"][name]).is_valid(bad),
                f"{name}: invalid review control accepted")
    print("OPENAPI_REVIEW_OK three typed operations, five sources, paired fixtures and error bodies")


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


def review_controls(doc, sources):
    api = sources["api"]
    wrong_listener = (api.replace(".merge(analysis::routes())", "")
                      .replace(".merge(offline::agent_routes())",
                               ".merge(offline::agent_routes()).merge(analysis::routes())"))
    try:
        routes(sources | {"api": wrong_listener})
    except ValueError:
        pass
    else:
        raise ValueError("label review on agent listener went undetected")
    actual = routes(sources)
    for name, (_, suffix, _) in REVIEW.items():
        path = "/v1/tenants/{tenant}/" + suffix
        entry = doc["paths"][path]
        for field, value in (
            ("security", []), ("security", [{"Agent": [], "AgentCertificate": []}]),
            ("servers", doc["paths"]["/v1/agent/claims"]["servers"]),
            ("operationId", name + "Changed"),
            ("responses", {s: r for s, r in entry["post"]["responses"].items() if s != "429"}),
        ):
            bad = {"post": entry["post"] | {field: value}}
            try:
                operations(doc | {"paths": doc["paths"] | {path: bad}}, actual)
            except ValueError:
                continue
            raise ValueError(f"{name}: undetected {field} drift")
    bad = copy.deepcopy(doc)
    bad["components"]["schemas"]["ReviewSource"]["x-vellum-access"]["stored_version"]["scope"] = "Labels.Analyze"
    try:
        review_contract(bad, operations(bad, actual), sources)
    except ValueError:
        pass
    else:
        raise ValueError("review authorization alternatives collapsed")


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
        "wrong review handler": {"analysis": sources["analysis"].replace("post(inspect_label)", "post(preview_label)")},
        "wrong review verb": {"analysis": sources["analysis"].replace("post(verify_label)", "get(verify_label)")},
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
    review_contract(doc, ops, sources)
    review_controls(doc, sources)
    with tempfile.TemporaryDirectory() as work:
        path = Path(work) / "wire.json"
        subprocess.run(["cargo", "test", "--locked", "--lib", "api::openapi::wire_samples"],
                       cwd=SERVICE, env={**os.environ, "VELLUM_OPENAPI_SAMPLES": str(path)}, check=True)
        samples = json.loads(path.read_bytes())
        print(f"OPENAPI_SERDE_OK api::openapi::wire_samples ({len(samples)} operations)")
    wire(doc, ops, samples)
    review_wire(doc, ops, samples)
    controls(doc, sources, ops, samples)
    print(f"OPENAPI_VALIDATION_OK {doc['openapi']}: {len(actual)} operations; OAI schema, wire samples, "
          "fleet SQL, nested and split routers, listener swaps, agent servers, method layers, "
          "handler swaps, reachability and invalid bodies passed")


if __name__ == "__main__":
    main()

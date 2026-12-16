// Run from the repository root. Only Node built-ins, the locked Rust workspace
// and the two native binaries built by CI are needed. Never log report bodies.
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const [cli, translator] = process.argv.slice(2);
const fixtures = "crates/label-review/fixtures";
const tickets = "integrations/fixtures/label-review";
const read = path => readFileSync(path, "utf8");
const cases = [];
const labels = [];

function run(binary, args, input, exit = 0) {
    const result = spawnSync(binary, args, {
        input, encoding: "utf8", timeout: 30_000, maxBuffer: 8 * 1024 * 1024 + 1,
        stdio: ["pipe", "pipe", "inherit"],
    });
    if (result.error) throw result.error;
    if (result.status !== exit) {
        throw new Error(`${binary} ${args[0]}: expected exit ${exit}, got ${result.status}`);
    }
    return result.stdout.replace(/\r?\n$/, "");
}

function native(label, operation, input, exit = 0) {
    const output = run(cli, ["label", operation, "-"], input, exit);
    // Keep the exact request (including malformed case data) and report strings.
    cases.push([operation, input, output]);
    labels.push(label);
    let report;
    try {
        report = JSON.parse(output);
    } catch {
        throw new Error(`${label}: invalid native report`);
    }
    if (!/^[0-9a-f]{64}$/.test(report.identity.input_sha256) || !Array.isArray(report.diagnostics)) {
        throw new Error(`${label}: missing identity or diagnostics`);
    }
    return report;
}

function matches(actual, projection) {
    if (projection === null || typeof projection !== "object") return actual === projection;
    if (!actual || typeof actual !== "object" || Array.isArray(actual) !== Array.isArray(projection)) {
        return false;
    }
    if (Array.isArray(projection) && actual.length !== projection.length) return false;
    return Object.entries(projection).every(([key, value]) => matches(actual[key], value));
}

const expected = JSON.parse(read(`${fixtures}/expected.json`));
for (const name of ["inspect-badge", "inspect-linked", "inspect-thermal", "inspect-translation",
                    "preview-badge", "verify-badge", "verify-disabled-seats"]) {
    if (!expected[`${name}.json`]) throw new Error(`Missing projection for ${name}`);
}
for (const [name, projection] of Object.entries(expected)) {
    const operation = name.split("-")[0];
    const exit = projection.status === "blocked" || projection.verdict === "fail" ? 2 : 0;
    const report = native(name, operation, read(`${fixtures}/${name}`), exit);
    if (!matches(report, projection)) throw new Error(`${name}: wrong native projection`);
}

const suite = JSON.parse(read(`${tickets}/ticket.suite.json`));
for (const state of ["disabled", "enabled"]) {
    const source = JSON.parse(run(translator, [
        `${tickets}/ticket-${state}.xml`, "--mapping", `${tickets}/ticket.mapping.json`,
    ]));
    const enabled = state === "enabled";
    const verdict = enabled ? "pass" : "fail";
    const inspect = native(`${state} inspect`, "inspect", JSON.stringify({ source }));
    const preview = native(`${state} preview`, "preview", JSON.stringify({
        source, data: suite.cases[0].data, target: suite.target,
    }));
    const request = JSON.stringify({ source, suite });
    const report = native(`${state} verify`, "verify", request, enabled ? 0 : 2);
    const [result] = report.cases;
    if (inspect.status !== "ready" || !inspect.identity.translation.adapter_reported ||
        preview.status !== "rendered" || result.render_status !== "rendered" ||
        report.verdict !== verdict || result.verdict !== verdict || report.cases.length !== 1 ||
        result.id !== suite.cases[0].id || result.checks.length !== 2 ||
        JSON.stringify(result.output) !== JSON.stringify(preview.output)) {
        throw new Error(`${state}: wrong translation, verdict or receipt`);
    }
    for (const row of [1, 2]) {
        const check = result.checks[row - 1];
        const emitted = result.evidence.some(e => e.element_id === "details" && e.channel === "text" &&
            e.binding?.table === "tickets" && e.binding.column === "seat" && e.outcome === "emitted" &&
            e.source_row === row && e.output_row === row);
        if (check.requirement_id !== "seat-line" || check.verdict !== verdict || emitted !== enabled ||
            check.location.element_id !== "details" || check.location.source_row !== row ||
            (enabled && check.location.output_row !== row) ||
            (!enabled && (check.code !== "required_output_missing" || check.reason !== "inactive_source"))) {
            throw new Error(`${state}: wrong seat evidence for row ${row}`);
        }
    }
}

const target = "wasm32-unknown-unknown";
const out = resolve(process.env.CARGO_TARGET_DIR || "target");
const temp = mkdtempSync(join(tmpdir(), "vellum-review-"));
try {
    const corpus = join(temp, "cases.json");
    writeFileSync(corpus, JSON.stringify(cases));
    const build = spawnSync("cargo", [
        "rustc", "--locked", "--release", "-p", "label-review", "--example", "review_parity",
        "--target", target, "--target-dir", out, "--", "-C", "link-arg=--export=main",
    ], { stdio: "inherit", env: { ...process.env, VELLUM_REVIEW_PARITY_CORPUS: corpus } });
    if (build.error) throw build.error;
    if (build.status !== 0) throw new Error(`WASM build failed: ${build.status}`);

    const path = join(out, target, "release/examples/review_parity.wasm");
    const mod = await WebAssembly.compile(readFileSync(path));
    // Transitive wasm-bindgen metadata may leave unused imports. No host
    // implementation may supply a result or silently stand in for engine code.
    const imports = Object.create(null);
    for (const { module, name, kind } of WebAssembly.Module.imports(mod)) {
        if (kind !== "function") throw new Error(`Unexpected WASM import ${module}.${name}`);
        const namespace = imports[module] ??= Object.create(null);
        namespace[name] = () => { throw new Error(`Unexpected host call ${module}.${name}`); };
    }
    const instance = await WebAssembly.instantiate(mod, imports);
    const completed = instance.exports.main(0, 0);
    if (completed !== 128 + cases.length) {
        throw new Error(`WASM mismatch: ${labels[completed - 1] ?? `invalid completion ${completed}`}`);
    }
} finally {
    rmSync(temp, { recursive: true });
}
console.log(`${process.platform}/${process.arch} vs ${target}: Node ${process.version}, V8 ${process.versions.v8}, ${cases.length} reports`);
console.log("LABEL_REVIEW_WASM_OK");

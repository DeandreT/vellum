import assert from "node:assert/strict";
import test from "node:test";
import { connection, session } from "./session.mjs";

const tenant = "10000000-0000-4000-8000-000000000001";
const audience = "10000000-0000-4000-8000-000000000002";
const account = { tenantId: tenant, localAccountId: "10000000-0000-4000-8000-000000000003" };
const settings = { tenant, audience, client_id: "10000000-0000-4000-8000-000000000004" };

test("uses the configured tenant, exact HTTPS redirect and memory-only cache", () => {
    const config = connection(settings, "https://vellum.invalid").msal;
    assert.equal(config.auth.authority, `https://login.microsoftonline.com/${tenant}`);
    assert.equal(config.auth.redirectUri, "https://vellum.invalid/enterprise-auth/redirect.html");
    assert.equal(config.auth.OIDCOptions.responseMode, "fragment");
    assert.equal(config.cache.cacheLocation, "memoryStorage");
    assert.equal(config.system.serverTelemetryEnabled, false);
    assert.equal(config.system.loggerOptions.piiLoggingEnabled, false);
    assert.throws(() => connection(settings, "https://vellum.invalid/other"));
    assert.throws(() => connection(settings, "http://vellum.invalid"));
    assert.throws(() => connection({ ...settings, tenant: "common" }, "https://vellum.invalid"));
});

test("obtains only the selected workflow scope and drops late results after sign-out", async () => {
    let finishToken;
    const requests = [];
    const client = {
        async loginPopup(request) {
            requests.push(request.scopes);
            return { account };
        },
        acquireTokenSilent(request) {
            requests.push(request.scopes);
            assert.equal(request.account, account);
            return new Promise((resolve) => { finishToken = resolve; });
        },
        async clearCache() {},
    };
    const operator = session(client, settings);
    await assert.rejects(operator.token("Jobs.Operate"));
    assert.equal(await operator.signIn("Jobs.Operate"), account.localAccountId);
    const pending = operator.token("Jobs.Operate");
    const discarded = assert.rejects(pending);
    await operator.signOut();
    finishToken({ account, accessToken: "synthetic-response" });
    await discarded;
    assert.deepEqual(requests, [[`api://${audience}/Jobs.Operate`], [`api://${audience}/Jobs.Operate`]]);
    await assert.rejects(operator.token("Jobs.Operate"));
});

test("a silent response must match the signed-in human and directory", async () => {
    let returned = account;
    const operator = session({
        async loginPopup() { return { account }; },
        async acquireTokenSilent() { return { account: returned, accessToken: "synthetic" }; },
    }, settings);
    await operator.signIn("Jobs.Operate");
    assert.equal(await operator.token("Jobs.Operate"), "synthetic");
    returned = { ...account, localAccountId: "10000000-0000-4000-8000-000000000005" };
    await assert.rejects(operator.token("Jobs.Operate"));
    returned = { ...account, tenantId: audience };
    await assert.rejects(operator.token("Jobs.Operate"));
});

test("refuses completed login for a different directory", async () => {
    const operator = session({
        async loginPopup() { return { account: { ...account, tenantId: audience } }; },
    }, settings);
    await assert.rejects(operator.signIn("Releases.Review"));
    await assert.rejects(operator.token("Releases.Review"));
});

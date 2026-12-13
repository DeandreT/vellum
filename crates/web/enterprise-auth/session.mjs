const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

export function connection({ tenant, audience, client_id: clientId }, origin) {
    const ids = [tenant, audience, clientId].map((value) => {
        if (typeof value !== "string" || !uuid.test(value) || !/[1-9a-f]/.test(value)) {
            throw new Error("Invalid enterprise sign-in configuration.");
        }
        return value;
    });
    if (!origin.startsWith("https://") || new URL(origin).origin !== origin) {
        throw new Error("Enterprise sign-in requires HTTPS.");
    }
    return {
        tenant: ids[0],
        audience: ids[1],
        msal: {
            auth: {
                clientId: ids[2],
                authority: `https://login.microsoftonline.com/${ids[0]}`,
                redirectUri: new URL("/enterprise-auth/redirect.html", origin).href,
                OIDCOptions: { responseMode: "fragment" },
            },
            // In v5 popup and silent flows, the PKCE verifier stays in the
            // active request. Full-page redirect flow would persist it.
            cache: { cacheLocation: "memoryStorage" },
            system: {
                allowPlatformBroker: false,
                serverTelemetryEnabled: false,
                loggerOptions: { loggerCallback: () => {}, piiLoggingEnabled: false },
            },
        },
    };
}

export function session(client, { tenant, audience }) {
    let account;
    let actor;
    let generation = 0;
    const scopes = (name) => [`api://${audience}/${name}`];
    return {
        async signIn(name) {
            const request = ++generation;
            account = undefined;
            actor = undefined;
            const result = await client.loginPopup({ scopes: scopes(name), prompt: "select_account" });
            if (request !== generation || result.account?.tenantId !== tenant
                || !uuid.test(result.account.localAccountId) || !/[1-9a-f]/.test(result.account.localAccountId)) {
                throw new Error("Enterprise sign-in did not return an account for this tenant.");
            }
            account = result.account;
            actor = account.localAccountId;
            return actor;
        },
        async token(name) {
            if (!account) {
                throw new Error("Sign in before contacting Vellum.");
            }
            const request = generation;
            const result = await client.acquireTokenSilent({ scopes: scopes(name), account });
            if (generation !== request || !result.accessToken
                || result.account?.tenantId !== tenant || result.account.localAccountId !== actor) {
                throw new Error("Sign in again before contacting Vellum.");
            }
            return result.accessToken;
        },
        async signOut() {
            generation += 1;
            account = undefined;
            actor = undefined;
            await client.clearCache();
        },
    };
}

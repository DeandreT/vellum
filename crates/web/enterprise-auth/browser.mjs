import { PublicClientApplication } from "./vendor/msal-browser/index.mjs";
import { connection, session } from "./session.mjs";

let provider;

export async function prepare(identity) {
    const configuration = connection(identity, location.origin);
    const client = new PublicClientApplication(configuration.msal);
    await client.initialize();
    provider = session(client, configuration);
}

export function signIn(scope) {
    return provider.signIn(scope);
}

export function token(scope) {
    return provider.token(scope);
}

export function signOut() {
    return provider.signOut();
}

use std::{str::FromStr, sync::Arc, time::Duration};

use anyhow::{Result, ensure};
use azure_core::{
    credentials::{AccessToken, TokenCredential},
    time::OffsetDateTime,
};
use azure_identity::{ManagedIdentityCredential, ManagedIdentityCredentialOptions, UserAssignedId};
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions, PgSslMode},
};
use uuid::Uuid;

const POSTGRES_SCOPE: &str = "https://ossrdbms-aad.database.windows.net/.default";

pub async fn connect(url: &str, verify_tls: bool, identity: Option<Uuid>) -> Result<PgPool> {
    let options = PgConnectOptions::from_str(url)
        .map_err(|_| anyhow::anyhow!("invalid database configuration"))?;
    let options = if verify_tls {
        options.ssl_mode(PgSslMode::VerifyFull)
    } else {
        options
    };
    let pool_options = PgPoolOptions::new()
        .max_connections(8)
        .acquire_timeout(Duration::from_secs(5));
    let Some(identity) = identity else {
        return pool_options
            .connect_with(options)
            .await
            .map_err(|_| anyhow::anyhow!("database connection failed"));
    };
    ensure!(
        verify_tls,
        "managed identity requires verified PostgreSQL TLS"
    );
    ensure!(!identity.is_nil(), "managed identity client ID is missing");
    let credential = ManagedIdentityCredential::new(Some(ManagedIdentityCredentialOptions {
        user_assigned_id: Some(UserAssignedId::ClientId(identity.to_string())),
        ..Default::default()
    }))
    .map_err(|_| anyhow::anyhow!("database managed identity configuration failed"))?;
    let token = postgres_token(credential.as_ref()).await?;
    let pool = pool_options
        .connect_with(options.clone().password(token.token.secret()))
        .await
        .map_err(|_| anyhow::anyhow!("managed identity database connection failed"))?;
    let refresh = pool.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = refresh.close_event() => {},
            () = refresh_tokens(&refresh, options, credential, token) => {},
        }
    });
    Ok(pool)
}

async fn postgres_token(credential: &dyn TokenCredential) -> Result<AccessToken> {
    let token = tokio::time::timeout(
        Duration::from_secs(10),
        credential.get_token(&[POSTGRES_SCOPE], None),
    )
    .await?
    .map_err(|_| anyhow::anyhow!("managed identity PostgreSQL token unavailable"))?;
    ensure!(!token.token.secret().is_empty() && token.expires_on > OffsetDateTime::now_utc());
    Ok(token)
}

async fn refresh_tokens(
    pool: &PgPool,
    options: PgConnectOptions,
    credential: Arc<dyn TokenCredential>,
    mut token: AccessToken,
) {
    loop {
        let remaining = (token.expires_on - OffsetDateTime::now_utc()).whole_seconds();
        let delay = remaining.saturating_sub(300).clamp(5, 3600) as u64;
        tokio::time::sleep(Duration::from_secs(delay)).await;
        match postgres_token(credential.as_ref()).await {
            Ok(new) => {
                if new.token.secret() != token.token.secret() {
                    pool.set_connect_options(options.clone().password(new.token.secret()));
                    tracing::info!(event = "postgres_identity_refreshed");
                }
                token = new;
            }
            Err(_) => tracing::warn!(event = "postgres_identity_refresh_failed"),
        }
    }
}

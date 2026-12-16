use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use axum::http::{HeaderMap, header::AUTHORIZATION};
use ir::Sha256Digest;
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header, jwk::JwkSet};
use release_policy::Role;
use serde::Deserialize;
use sqlx::{PgExecutor, PgPool};
use tokio::sync::RwLock;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct Agent {
    pub tenant: Uuid,
    pub site: Uuid,
    pub id: Uuid,
}

#[derive(Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Principal {
    Human {
        subject: Uuid,
    },
    Agent(Agent),
    #[serde(skip)]
    CertificateAgent {
        agent: Agent,
        pin: CertificatePin,
    },
}

#[derive(Clone)]
pub struct CertificatePin {
    principal: Uuid,
    digest: Sha256Digest,
}

impl CertificatePin {
    pub(crate) async fn enrollment<'e>(
        &self,
        db: impl PgExecutor<'e>,
    ) -> Result<Option<Agent>, sqlx::Error> {
        let enrollment: Option<(Uuid, Uuid, Uuid)> = sqlx::query_as(
            "SELECT tenant_id, site_id, agent_id FROM agent_certificates
             WHERE certificate_sha256 = $1 AND principal_id = $2 AND not_after > clock_timestamp()",
        )
        .bind(self.digest.as_str())
        .bind(self.principal)
        .fetch_optional(db)
        .await?;
        Ok(enrollment.map(|(tenant, site, id)| Agent { tenant, site, id }))
    }
}

#[derive(Clone)]
pub enum Auth {
    Local(Arc<HashMap<String, Principal>>),
    Entra(Arc<Entra>),
}

#[derive(Clone, Copy)]
pub enum Scope {
    Publish,
    Operate,
    Analyze,
    ManageIdentity,
    ExportAudit,
    Agent,
}

impl Scope {
    fn name(self) -> &'static str {
        match self {
            Self::Publish => "Revisions.Publish",
            Self::Operate => "Jobs.Operate",
            Self::Analyze => "Labels.Analyze",
            Self::ManageIdentity => "Administration.Manage",
            Self::ExportAudit => "Audit.Export",
            Self::Agent => "Jobs.Agent",
        }
    }
}

impl Auth {
    pub fn local(json: &str) -> Result<Self> {
        let entries: HashMap<String, Principal> = serde_json::from_str(json)?;
        for digest in entries.keys() {
            Sha256Digest::try_from(digest.clone())?;
        }
        ensure!(!entries.is_empty(), "local credentials are missing");
        Ok(Self::Local(Arc::new(entries)))
    }

    pub async fn authenticate(
        &self,
        headers: &HeaderMap,
        scope: Scope,
        db: &PgPool,
    ) -> Result<Option<Principal>> {
        let Some(token) = bearer(headers) else {
            return Ok(None);
        };
        match self {
            Self::Local(entries) => Ok(entries
                .get(Sha256Digest::of(token.as_bytes()).as_str())
                .cloned()),
            Self::Entra(entra) => entra.authenticate(token, headers, scope, db).await,
        }
    }

    pub async fn release_identity(&self, headers: &HeaderMap) -> Option<(Uuid, Vec<Role>)> {
        const SCOPES: &[(&str, Role)] = &[
            ("Releases.Author", Role::Author),
            ("Releases.Review", Role::Reviewer),
            ("Releases.Publish", Role::Publisher),
        ];
        let token = bearer(headers)?;
        match self {
            Self::Local(entries) => {
                let Principal::Human { subject } =
                    entries.get(Sha256Digest::of(token.as_bytes()).as_str())?
                else {
                    return None;
                };
                Some((*subject, SCOPES.iter().map(|(_, role)| *role).collect()))
            }
            Self::Entra(entra) => {
                let claims = entra.claims(token).await?;
                if claims.idtyp == "app" {
                    return None;
                }
                let roles: Vec<_> = SCOPES
                    .iter()
                    .filter_map(|(scope, role)| {
                        claims
                            .scp
                            .split_ascii_whitespace()
                            .any(|value| value == *scope)
                            .then_some(*role)
                    })
                    .collect();
                (!roles.is_empty()).then_some((claims.oid, roles))
            }
        }
    }
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

pub struct Entra {
    tenant: Uuid,
    issuer: String,
    audience: String,
    keys: RwLock<(Instant, JwkSet)>,
}

#[derive(Clone, Deserialize)]
struct Claims {
    oid: Uuid,
    tid: Uuid,
    #[serde(default)]
    scp: String,
    #[serde(default)]
    roles: Vec<String>,
    #[serde(default)]
    idtyp: String,
}

impl Entra {
    #[cfg(test)]
    pub(crate) fn test_authority(tenant: Uuid, audience: Uuid, keys: JwkSet) -> Auth {
        Auth::Entra(Arc::new(Self {
            tenant,
            issuer: format!("https://login.microsoftonline.com/{tenant}/v2.0"),
            audience: audience.to_string(),
            keys: RwLock::new((Instant::now(), keys)),
        }))
    }

    pub async fn start(tenant: Uuid, audience: Uuid) -> Result<Arc<Self>> {
        let client = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()?;
        let url = format!("https://login.microsoftonline.com/{tenant}/discovery/v2.0/keys");
        let initial = fetch_keys(&client, &url).await?;
        let this = Arc::new(Self {
            tenant,
            issuer: format!("https://login.microsoftonline.com/{tenant}/v2.0"),
            audience: audience.to_string(),
            keys: RwLock::new((Instant::now(), initial)),
        });
        let weak = Arc::downgrade(&this);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(300)).await;
                let Some(this) = weak.upgrade() else { break };
                match fetch_keys(&client, &url).await {
                    Ok(keys) => *this.keys.write().await = (Instant::now(), keys),
                    Err(_) => tracing::warn!(event = "entra_keys_refresh_failed"),
                }
            }
        });
        Ok(this)
    }

    async fn claims(&self, token: &str) -> Option<Claims> {
        let header = decode_header(token).ok()?;
        if header.alg != Algorithm::RS256 {
            return None;
        }
        let key_id = header.kid?;
        let (updated, keys) = &*self.keys.read().await;
        if updated.elapsed() >= Duration::from_secs(12 * 3600) {
            return None;
        }
        let key = DecodingKey::from_jwk(keys.find(&key_id)?).ok()?;
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_audience(&[&self.audience]);
        validation.set_issuer(&[&self.issuer]);
        validation.validate_nbf = true;
        validation.set_required_spec_claims(&["exp", "nbf", "aud", "iss"]);
        let claims = decode::<Claims>(token, &key, &validation).ok()?.claims;
        (claims.tid == self.tenant).then_some(claims)
    }

    async fn authenticate(
        &self,
        token: &str,
        headers: &HeaderMap,
        scope: Scope,
        db: &PgPool,
    ) -> Result<Option<Principal>> {
        let Some(claims) = self.claims(token).await else {
            return Ok(None);
        };
        if !matches!(scope, Scope::Agent) {
            return Ok((claims.idtyp != "app"
                && claims
                    .scp
                    .split_ascii_whitespace()
                    .any(|value| value == scope.name()))
            .then_some(Principal::Human {
                subject: claims.oid,
            }));
        }
        if claims.idtyp != "app" || !claims.roles.iter().any(|role| role == scope.name()) {
            return Ok(None);
        }
        let Some(digest) = certificate_digest(headers) else {
            return Ok(None);
        };
        let pin = CertificatePin {
            principal: claims.oid,
            digest,
        };
        Ok(pin
            .enrollment(db)
            .await?
            .map(|agent| Principal::CertificateAgent { agent, pin }))
    }
}

async fn fetch_keys(client: &reqwest::Client, url: &str) -> Result<JwkSet> {
    let keys: JwkSet = client
        .get(url)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await
        .context("Entra key set")?;
    ensure!(!keys.keys.is_empty(), "Entra key set is empty");
    Ok(keys)
}

fn certificate_digest(headers: &HeaderMap) -> Option<Sha256Digest> {
    // This header is overwritten by the dedicated ACA mTLS ingress. No
    // production deployment may expose the agent container via another route.
    let value = headers.get("x-forwarded-client-cert")?.to_str().ok()?;
    let thumbprint = value
        .split(';')
        .find_map(|field| field.trim().strip_prefix("Hash="))?;
    Sha256Digest::try_from(thumbprint.to_ascii_lowercase()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn certificate_uses_the_platform_sha256_thumbprint() {
        let digest = Sha256Digest::of(b"synthetic certificate");
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-client-cert",
            format!(
                "Hash={};Cert=\"-----BEGIN CERTIFICATE-----...\";",
                digest.as_str().to_uppercase()
            )
            .parse()
            .unwrap(),
        );
        assert_eq!(certificate_digest(&headers), Some(digest));
        headers.insert(
            "x-forwarded-client-cert",
            "Hash=bad;Cert=\"not a thumbprint\";".parse().unwrap(),
        );
        assert_eq!(certificate_digest(&headers), None);
    }
}

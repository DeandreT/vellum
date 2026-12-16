mod review;

pub use review::ReviewClientError;

use std::{
    net::IpAddr,
    thread,
    time::{Duration, SystemTime},
};

use ir::{Record, Sha256Digest};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use thiserror::Error;
use ureq::{
    Agent, Body,
    http::{HeaderValue, Response, Uri, header},
};
use uuid::Uuid;

use crate::{InstanceReceipt, ProductionError, ProductionJob};

const RETRY_DELAYS: [Duration; 2] = [Duration::from_millis(250), Duration::from_secs(1)];
const MAX_RETRY_DELAY: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, Serialize)]
pub struct SubmitJob {
    pub revision_id: Uuid,
    pub site_id: Uuid,
    pub printer_id: String,
    pub data: Record,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Submission {
    pub job_id: Uuid,
    pub replayed: bool,
    pub attempts: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Pending,
    Ready,
    Held,
    Captured,
    Accepted,
    Uncertain,
    QueueFailed,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct JobStatus {
    pub job_id: Uuid,
    pub revision_id: Uuid,
    pub site_id: Uuid,
    pub printer_id: String,
    pub state: JobState,
    pub content_sha256: Option<Sha256Digest>,
    pub content_length: Option<u64>,
}

#[derive(Debug, Error)]
pub enum ClientError {
    #[error(transparent)]
    Production(#[from] ProductionError),
    #[error(
        "service URL must use HTTPS, or HTTP on a loopback IP, without credentials, query or fragment"
    )]
    Url,
    #[error("bearer token is empty or invalid")]
    Token,
    #[error("service request did not complete")]
    Transport,
    #[error("service returned an unreadable receipt")]
    Receipt,
    #[error("service returned HTTP {status}")]
    Http {
        status: u16,
        retry_after: Option<Duration>,
    },
    #[error("an earlier attempt is unconfirmed; retry returned: {0}")]
    AfterRetry(Box<ClientError>),
}

impl ClientError {
    pub fn can_retry(&self) -> bool {
        matches!(
            self,
            Self::Transport
                | Self::Receipt
                | Self::AfterRetry(_)
                | Self::Http {
                    status: 408 | 429 | 500..=599,
                    ..
                }
        )
    }

    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Http { status, .. } => Some(*status),
            Self::AfterRetry(error) => error.status(),
            _ => None,
        }
    }

    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::Http { retry_after, .. } => *retry_after,
            Self::AfterRetry(error) => error.retry_after(),
            _ => None,
        }
    }

    fn after_attempts(self, attempts: usize) -> Self {
        if attempts > 1 && !self.can_retry() {
            Self::AfterRetry(Box::new(self))
        } else {
            self
        }
    }

    fn retry_delay(&self, fallback: Duration) -> Option<Duration> {
        let delay = self.retry_after().unwrap_or(fallback);
        (self.can_retry() && delay <= MAX_RETRY_DELAY).then_some(delay)
    }
}

#[derive(Clone)]
pub struct Client {
    base: String,
    token: HeaderValue,
    agent: Agent,
}

impl Client {
    pub fn new(url: &str, token: &str) -> Result<Self, ClientError> {
        Ok(Self {
            base: url.trim_end_matches('/').to_owned(),
            token: bearer_header(token).ok_or(ClientError::Token)?,
            agent: http_agent(url, false, Duration::from_secs(10)).ok_or(ClientError::Url)?,
        })
    }

    /// Retry only the exact same payload with the exact same idempotency key.
    pub fn submit(
        &self,
        tenant: Uuid,
        key: Uuid,
        job: &SubmitJob,
    ) -> Result<Submission, ClientError> {
        self.submit_request(tenant, key, job)
    }

    /// Admit an atomic production batch. Serial allocation stays on the service.
    pub fn submit_production(
        &self,
        tenant: Uuid,
        key: Uuid,
        job: &ProductionJob,
    ) -> Result<Submission, ClientError> {
        job.validate()?;
        self.submit_request(tenant, key, job)
    }

    fn submit_request(
        &self,
        tenant: Uuid,
        key: Uuid,
        job: &impl Serialize,
    ) -> Result<Submission, ClientError> {
        for (attempt, delay) in RETRY_DELAYS.into_iter().enumerate() {
            match self.submit_once(tenant, key, job, attempt + 1) {
                Err(error) => match error.retry_delay(delay) {
                    Some(delay) => thread::sleep(delay),
                    None => return Err(error.after_attempts(attempt + 1)),
                },
                ok => return ok,
            }
        }
        let attempts = RETRY_DELAYS.len() + 1;
        self.submit_once(tenant, key, job, attempts)
            .map_err(|error| error.after_attempts(attempts))
    }

    pub fn status(&self, tenant: Uuid, job: Uuid) -> Result<JobStatus, ClientError> {
        let mut response = self
            .agent
            .get(format!("{}/v1/tenants/{tenant}/jobs/{job}", self.base))
            .header(header::AUTHORIZATION, &self.token)
            .call()
            .map_err(|_| ClientError::Transport)?;
        if response.status() != 200 {
            return Err(response_error(&response));
        }
        let status: JobStatus = response_json(&mut response)?;
        if status.job_id != job {
            return Err(ClientError::Receipt);
        }
        Ok(status)
    }

    pub fn instances(&self, tenant: Uuid, job: Uuid) -> Result<Vec<InstanceReceipt>, ClientError> {
        let mut response = self
            .agent
            .get(format!(
                "{}/v1/tenants/{tenant}/jobs/{job}/instances",
                self.base
            ))
            .header(header::AUTHORIZATION, &self.token)
            .call()
            .map_err(|_| ClientError::Transport)?;
        if response.status() != 200 {
            return Err(response_error(&response));
        }
        response
            .body_mut()
            .with_config()
            .limit(16 * 1024 * 1024)
            .read_json()
            .map_err(|_| ClientError::Receipt)
    }

    fn submit_once(
        &self,
        tenant: Uuid,
        key: Uuid,
        job: &impl Serialize,
        attempts: usize,
    ) -> Result<Submission, ClientError> {
        #[derive(Deserialize)]
        struct Receipt {
            job_id: Uuid,
        }
        let mut response = self
            .agent
            .post(format!("{}/v1/tenants/{tenant}/jobs", self.base))
            .header(header::AUTHORIZATION, &self.token)
            .header("Idempotency-Key", key.to_string())
            .send_json(job)
            .map_err(|_| ClientError::Transport)?;
        let replayed = match response.status().as_u16() {
            201 => false,
            200 => true,
            _ => return Err(response_error(&response)),
        };
        let Receipt { job_id } = response_json(&mut response)?;
        Ok(Submission {
            job_id,
            replayed,
            attempts,
        })
    }
}

pub(crate) fn http_agent(url: &str, allow_query: bool, timeout: Duration) -> Option<Agent> {
    let uri: Uri = url.parse().ok()?;
    let is_loopback = uri
        .host()
        .and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok())
        .is_some_and(|ip| ip.is_loopback());
    let https = uri.scheme_str() == Some("https");
    let unsafe_url = uri
        .authority()
        .is_none_or(|value| value.as_str().contains('@'))
        || (!allow_query && uri.query().is_some())
        || url.contains('#');
    if unsafe_url || !(https || uri.scheme_str() == Some("http") && is_loopback) {
        return None;
    }
    let config = Agent::config_builder()
        .https_only(https)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(timeout));
    let config = if is_loopback {
        config.proxy(None)
    } else {
        config
    };
    Some(config.build().new_agent())
}

pub(crate) fn bearer_header(token: &str) -> Option<HeaderValue> {
    if token.is_empty() || token.bytes().any(|byte| byte.is_ascii_whitespace()) {
        return None;
    }
    let mut value = HeaderValue::from_str(&format!("Bearer {token}")).ok()?;
    value.set_sensitive(true);
    Some(value)
}

fn response_json<T: DeserializeOwned>(response: &mut Response<Body>) -> Result<T, ClientError> {
    response
        .body_mut()
        .with_config()
        .limit(64 * 1024)
        .read_json()
        .map_err(|_| ClientError::Receipt)
}

fn retry_after(response: &Response<Body>) -> Option<Duration> {
    response
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            value
                .parse::<u64>()
                .map(Duration::from_secs)
                .ok()
                .or_else(|| {
                    httpdate::parse_http_date(value)
                        .ok()
                        .map(|date| date.duration_since(SystemTime::now()).unwrap_or_default())
                })
        })
}

fn response_error(response: &Response<Body>) -> ClientError {
    ClientError::Http {
        status: response.status().as_u16(),
        retry_after: retry_after(response),
    }
}

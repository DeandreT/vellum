//! Review is read-only. Never send job keys or retry a domain finding, malformed
//! report, or deterministic rejection using the more permissive Jobs policy.

use std::{collections::BTreeSet, io::Read, thread, time::Duration};

use label_review::{
    Binding, Check, CheckResult, INSPECTIONS_PATH, Identity, InspectRequest, InspectResponse,
    MAX_ARTIFACT_BYTES, MAX_RESPONSE_BYTES, OutputMode, OutputReceipt, PREVIEWS_PATH,
    PreviewRequest, PreviewResponse, RenderStatus, Requirement, ReviewError, Source, TargetFormat,
    VERIFICATIONS_PATH, Verdict, VerificationCase, VerifyRequest, VerifyResponse,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use thiserror::Error;
use ureq::{
    Body,
    http::{Response, header},
};
use uuid::Uuid;

use super::{Client, MAX_RETRY_DELAY, RETRY_DELAYS, retry_after};

/// A blocked preview or a failing/inconclusive suite is a successful HTTP report.
/// This error is for local request validation, delivery or an invalid response.
#[derive(Debug, Error)]
pub enum ReviewClientError {
    #[error(transparent)]
    Request(#[from] ReviewError),
    #[error("label review request did not complete")]
    Transport,
    #[error("service returned an invalid or oversized label review report")]
    Report,
    #[error("label review service returned HTTP {status}")]
    Http {
        status: u16,
        /// A bounded service error code, never the raw response or parser text.
        error: Option<String>,
        retry_after: Option<Duration>,
    },
}

impl ReviewClientError {
    pub fn can_retry(&self) -> bool {
        matches!(
            self,
            Self::Transport
                | Self::Http {
                    status: 429 | 503,
                    ..
                }
        )
    }

    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::Http { retry_after, .. } => *retry_after,
            _ => None,
        }
    }
}

impl Client {
    /// Inspect paint order, declared inputs and potential dependencies without sample data.
    pub fn inspect_label(
        &self,
        tenant: Uuid,
        request: &InspectRequest,
    ) -> Result<InspectResponse, ReviewClientError> {
        request.validate()?;
        let report: InspectResponse = self.review(tenant, INSPECTIONS_PATH, request)?;
        check_identity(&report.identity, &request.identity()?, &request.source)?;
        Ok(report)
    }

    /// Render one design preview. Verify its decoded length and digest before returning it.
    pub fn preview_label(
        &self,
        tenant: Uuid,
        request: &PreviewRequest,
    ) -> Result<PreviewResponse, ReviewClientError> {
        request.validate()?;
        let report: PreviewResponse = self.review(tenant, PREVIEWS_PATH, request)?;
        let (identity, target) = match &report {
            PreviewResponse::Rendered {
                identity,
                target,
                preview,
                output,
                ..
            } => {
                check_output(output, target.format)?;
                let pixels = u64::from(preview.width_px) * u64::from(preview.height_px);
                if pixels == 0
                    || pixels > ir::MAX_PIXELS as u64
                    || preview.content_length == 0
                    || (target.format == TargetFormat::Png
                        && (preview.content_length != output.content_length
                            || preview.content_sha256 != output.content_sha256))
                {
                    return Err(ReviewClientError::Report);
                }
                preview.decode().map_err(|_| ReviewClientError::Report)?;
                (identity, target)
            }
            PreviewResponse::Blocked {
                identity, target, ..
            } => (identity, target),
        };
        check_identity(identity, &request.identity()?, &request.source)?;
        if *target != request.target {
            return Err(ReviewClientError::Report);
        }
        Ok(report)
    }

    /// Verify the ordered cases. A transport success is not a passing verdict.
    pub fn verify_label(
        &self,
        tenant: Uuid,
        request: &VerifyRequest,
    ) -> Result<VerifyResponse, ReviewClientError> {
        request.validate()?;
        let report: VerifyResponse = self.review(tenant, VERIFICATIONS_PATH, request)?;
        check_identity(&report.identity, &request.identity()?, &request.source)?;
        if report.target != request.suite.target
            || report.cases.len() != request.suite.cases.len()
            || report.verdict != Verdict::aggregate(report.cases.iter().map(|c| c.verdict))
        {
            return Err(ReviewClientError::Report);
        }
        for (case, input) in report.cases.iter().zip(&request.suite.cases) {
            if case.id != input.id
                || case.output.is_some() != (case.render_status == RenderStatus::Rendered)
            {
                return Err(ReviewClientError::Report);
            }
            if let Some(output) = &case.output {
                check_output(output, report.target.format)?;
            }
            if case.verdict == Verdict::Pass
                && (case.render_status != RenderStatus::Rendered
                    || !complete_pass(&request.suite.requirements, input, &case.checks))
            {
                return Err(ReviewClientError::Report);
            }
        }
        Ok(report)
    }

    fn review<T: DeserializeOwned>(
        &self,
        tenant: Uuid,
        path: &str,
        request: &impl Serialize,
    ) -> Result<T, ReviewClientError> {
        let url = format!("{}/v1/tenants/{tenant}{path}", self.base);
        // validate() already applied the shared encoded request limit. Serialize
        // once here so each attempt carries exactly the same typed input.
        let bytes = serde_json::to_vec(request).map_err(|_| ReviewError::Serialization)?;
        for delay in RETRY_DELAYS {
            match self.review_once(&url, &bytes) {
                Err(error) if error.can_retry() => {
                    let wait = error.retry_after().unwrap_or(delay);
                    if wait > MAX_RETRY_DELAY {
                        return Err(error);
                    }
                    thread::sleep(wait);
                }
                result => return result,
            }
        }
        self.review_once(&url, &bytes)
    }

    fn review_once<T: DeserializeOwned>(
        &self,
        url: &str,
        bytes: &[u8],
    ) -> Result<T, ReviewClientError> {
        let mut response = self
            .agent
            .post(url)
            .header(header::AUTHORIZATION, &self.token)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json")
            .header(header::ACCEPT_ENCODING, "identity")
            .send(bytes)
            .map_err(|_| ReviewClientError::Transport)?;
        if response.status() != 200 {
            return Err(rejection(&mut response));
        }
        let json = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json"));
        if !json {
            return Err(ReviewClientError::Report);
        }
        // Count bytes even for chunked bodies or an otherwise valid JSON value
        // followed by excessive whitespace. Jobs receipts have a separate 64 KiB limit.
        let mut body = Vec::new();
        response
            .body_mut()
            .as_reader()
            .take(MAX_RESPONSE_BYTES as u64 + 1)
            .read_to_end(&mut body)
            .map_err(|_| ReviewClientError::Transport)?;
        if body.len() > MAX_RESPONSE_BYTES {
            return Err(ReviewClientError::Report);
        }
        serde_json::from_slice(&body).map_err(|_| ReviewClientError::Report)
    }
}

// Check coverage, not the engine's evidence decisions. A positive table check
// covers original rows, not filtered output positions. Absence is scope-wide.
fn complete_pass(
    requirements: &[Requirement],
    input: &VerificationCase,
    checks: &[CheckResult],
) -> bool {
    let Some(record) = input.data.record() else {
        return false;
    };
    let mut expected = BTreeSet::new();
    for requirement in requirements.iter().filter(|r| r.applies_to(&input.id)) {
        let id = requirement.id.as_str();
        match &requirement.binding {
            Binding::Column { table, .. } if requirement.check != Check::Absent => {
                let Some(ir::Value::LookupTable(data)) = record.get(table) else {
                    return false;
                };
                if data.rows.is_empty() {
                    return false;
                }
                expected.extend((1..=data.rows.len()).map(|row| (id, Some(row))));
            }
            _ => {
                expected.insert((id, None));
            }
        }
    }
    checks.len() == expected.len()
        && checks.iter().all(|check| {
            check.verdict == Verdict::Pass
                && expected.remove(&(check.requirement_id.as_str(), check.location.source_row))
        })
}

fn check_identity(
    actual: &Identity,
    expected: &Identity,
    source: &Source,
) -> Result<(), ReviewClientError> {
    if actual.input_sha256 != expected.input_sha256
        || actual.source_kind != expected.source_kind
        || actual.strict != expected.strict
        || actual.contract_version != expected.contract_version
        || source
            .stored_version()
            .is_some_and(|pin| actual.package_sha256.as_ref() != Some(&pin.package_sha256))
    {
        return Err(ReviewClientError::Report);
    }
    Ok(())
}

fn check_output(receipt: &OutputReceipt, format: TargetFormat) -> Result<(), ReviewClientError> {
    if !(1..=MAX_ARTIFACT_BYTES).contains(&receipt.content_length)
        || (receipt.mode == OutputMode::Png) != (format == TargetFormat::Png)
    {
        return Err(ReviewClientError::Report);
    }
    Ok(())
}

fn rejection(response: &mut Response<Body>) -> ReviewClientError {
    #[derive(Deserialize)]
    struct Problem {
        error: String,
    }
    let error = response
        .body_mut()
        .with_config()
        .limit(8 * 1024)
        .read_json::<Problem>()
        .ok()
        .map(|p| p.error)
        .filter(|s| {
            (1..=64).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        });
    ReviewClientError::Http {
        status: response.status().as_u16(),
        error,
        retry_after: retry_after(response),
    }
}

//! Native transport for the four existing delegated operator operations.
use std::{
    io::{IsTerminal, Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
};

use serde::{Deserialize, de::DeserializeOwned};
use uuid::Uuid;

use super::Result;

#[derive(Deserialize, serde::Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Destination {
    Capture,
    Printer,
}

/// Supplied by the managed launcher in a private pipe, never by the scan field.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Setup {
    pub origin: String,
    pub tenant: Uuid,
    pub site: Uuid,
    pub site_name: String,
    pub printer_id: String,
    pub destination_name: String,
    pub destination: Destination,
    pub recovery_directory: PathBuf,
    bearer: String,
}

pub(super) const SIGN_IN: &str = "Station access unavailable. Close this window and sign in again.";
const CONFIG: &str =
    "This station isn't set up. Ask your supervisor to open it from the station launcher.";
const OFFLINE: &str = "Can't reach the station service. Check the connection and try again.";
pub(super) const INVALID: &str = "Couldn't verify the station response. Contact your supervisor.";

#[derive(PartialEq, Eq, Debug)]
pub(super) enum Failure {
    Rejected(&'static str),
    Other(&'static str),
}

impl Failure {
    pub fn message(self) -> &'static str {
        match self {
            Self::Rejected(message) | Self::Other(message) => message,
        }
    }
}

fn failure(status: u16, body: &[u8]) -> Failure {
    #[derive(Deserialize)]
    struct Error {
        error: String,
    }
    let code = serde_json::from_slice::<Error>(body).ok();
    match (status, code.as_ref().map(|e| e.error.as_str())) {
        (409, Some("stale_publication")) => Failure::Rejected(
            "The published label changed. Look up the order again and review the new label.",
        ),
        (410, Some("lookup_expired")) => {
            Failure::Rejected("The preview expired. Scan the order again to get a current label.")
        }
        (401, _) => Failure::Other(SIGN_IN),
        (403 | 404, _) => Failure::Other(
            "Unavailable at this station. Check the number and site or ask your supervisor.",
        ),
        (422 | 400, _) => {
            Failure::Other("Check the order number and label details with your supervisor.")
        }
        (409, _) => {
            Failure::Other("Conflicting request. Ask your supervisor to reconcile this job.")
        }
        _ => Failure::Other(OFFLINE),
    }
}

fn request_failure(path: &str, status: u16, body: &[u8]) -> Failure {
    if status == 422 && path.ends_with("/operator/lookups") {
        return Failure::Other(
            "Check the order number. If it matches, ask a supervisor to fix the order. Then scan the corrected order.",
        );
    }
    failure(status, body)
}

impl Setup {
    pub fn read() -> Result<Self> {
        let input = std::io::stdin();
        if input.is_terminal() {
            return Err(CONFIG);
        }
        let mut bytes = Vec::new();
        input
            .lock()
            .take(32769)
            .read_to_end(&mut bytes)
            .map_err(|_| CONFIG)?;
        if bytes.len() > 32768 {
            return Err(CONFIG);
        }
        let setup: Self = serde_json::from_slice(&bytes).map_err(|_| CONFIG)?;
        setup.validate()?;
        Ok(setup)
    }

    fn validate(&self) -> Result<()> {
        let setup = self;
        let origin = url::Url::parse(&setup.origin).map_err(|_| CONFIG)?;
        if origin.scheme() != "https"
            || origin.origin().ascii_serialization() != setup.origin
            || setup.tenant.is_nil()
            || setup.site.is_nil()
            || !setup.recovery_directory.is_absolute()
            || !setup.recovery_directory.is_dir()
            || [&setup.site_name, &setup.destination_name, &setup.printer_id]
                .iter()
                .any(|s| s.trim().is_empty() || s.len() > 128 || s.chars().any(char::is_control))
            || setup.bearer.is_empty()
            || setup.bearer.len() > 8192
            || !setup
                .bearer
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b))
        {
            return Err(CONFIG);
        }
        Ok(())
    }

    pub fn context(&self) -> Result<Uuid> {
        #[derive(Deserialize)]
        struct Context {
            operator_id: Uuid,
        }
        let path = format!("sites/{}/operator/context", self.site);
        self.request::<Context>(&path, None, None)
            .ok()
            .map(|context| context.operator_id)
            .filter(|id| !id.is_nil())
            .ok_or(SIGN_IN)
    }

    pub fn request<T: DeserializeOwned>(
        &self,
        path: &str,
        body: Option<&str>,
        key: Option<Uuid>,
    ) -> std::result::Result<T, Failure> {
        let url = format!("{}/v1/tenants/{}/{path}", self.origin, self.tenant);
        let bytes = self
            .transfer(&url, body, key)
            .map_err(|_| Failure::Other(OFFLINE))?;
        let (body, tail) = bytes.split_at(bytes.len().saturating_sub(4));
        let status = std::str::from_utf8(tail)
            .ok()
            .and_then(|s| s.strip_prefix('\n'))
            .and_then(|s| s.parse().ok())
            .ok_or(Failure::Other(INVALID))?;
        match status {
            200 | 201 => serde_json::from_slice(body).map_err(|_| Failure::Other(INVALID)),
            _ => Err(request_failure(path, status, body)),
        }
    }

    // Same system curl transport as the native agent, with delegated HTTPS only.
    // Pipe the order/request too: neither the operator input nor the bearer belongs on argv.
    fn transfer(
        &self,
        url: &str,
        body: Option<&str>,
        key: Option<Uuid>,
    ) -> std::io::Result<Vec<u8>> {
        const LIMIT: usize = 16 * 1024 * 1024;
        let mut config = format!("header = \"Authorization: Bearer {}\"\n", self.bearer);
        if let Some(key) = key {
            config.push_str(&format!("header = \"Idempotency-Key: {key}\"\n"));
        }
        if let Some(body) = body {
            config.push_str("header = \"Content-Type: application/json\"\n");
            config.push_str(&format!("data-binary = {}\n", serde_json::to_string(body)?));
        }
        #[cfg(windows)]
        let mut command = {
            use std::os::windows::process::CommandExt;
            let root = std::env::var_os("SystemRoot")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .ok_or_else(|| std::io::Error::other(CONFIG))?;
            let mut cmd = Command::new(root.join("System32/curl.exe"));
            cmd.creation_flags(0x0800_0000);
            cmd
        };
        #[cfg(not(windows))]
        let mut command = Command::new("/usr/bin/curl");
        let mut child = command
            .args([
                "-q",
                "--silent",
                "--globoff",
                "--noproxy",
                "*",
                "--proto",
                "=https",
                "--connect-timeout",
                "5",
                "--max-time",
                "25",
                "--max-filesize",
                &LIMIT.to_string(),
                "--header",
                "Cache-Control: no-store",
                "--config",
                "-",
                "--write-out",
                "\n%{http_code}",
                "--url",
                url,
            ])
            .env_remove("SSLKEYLOGFILE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut bytes = Vec::new();
        let transfer = (|| {
            child.stdin.take().unwrap().write_all(config.as_bytes())?;
            child
                .stdout
                .take()
                .unwrap()
                .take((LIMIT + 5) as u64)
                .read_to_end(&mut bytes)
        })();
        if transfer.is_err() || bytes.len() > LIMIT + 4 {
            let _ = child.kill();
        }
        let status = child.wait()?;
        transfer?;
        if !status.success() || bytes.len() > LIMIT + 4 {
            return Err(std::io::Error::other(OFFLINE));
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn managed_binding_requires_one_https_origin_and_private_input() {
        let dir = tempfile::tempdir().unwrap();
        let mut setup = Setup {
            origin: "https://station.example".into(),
            tenant: Uuid::from_u128(1),
            site: Uuid::from_u128(2),
            site_name: "North".into(),
            printer_id: "carton-capture".into(),
            destination_name: "Test bench".into(),
            destination: Destination::Capture,
            recovery_directory: dir.path().into(),
            bearer: "synthetic".into(),
        };
        assert!(setup.validate().is_ok());
        for origin in [
            "http://station.example",
            "https://user@station.example",
            "https://station.example/path",
            "https://station.example?redirect=other",
        ] {
            setup.origin = origin.into();
            assert!(setup.validate().is_err());
        }
        setup.origin = "https://station.example".into();
        setup.bearer = "invalid\nheader".into();
        assert!(setup.validate().is_err());
    }

    #[test]
    fn corrected_order_guidance_is_only_for_lookup_422() {
        let lookup = "sites/00000000-0000-0000-0000-000000000002/operator/lookups";
        let body = br#"{"error":"invalid_request","detail":"private"}"#;
        assert_eq!(
            request_failure(lookup, 422, body),
            Failure::Other(
                "Check the order number. If it matches, ask a supervisor to fix the order. Then scan the corrected order."
            )
        );
        for path in ["jobs", "jobs/123", "sites/123/operator/context"] {
            assert_eq!(request_failure(path, 422, body), failure(422, body));
        }
        for status in [400, 401, 403, 404, 409, 410, 503] {
            assert_eq!(request_failure(lookup, status, body), failure(status, body));
        }
    }

    #[test]
    fn only_explicit_non_admissions_release_the_saved_request() {
        assert!(matches!(
            failure(409, br#"{"error":"stale_publication"}"#),
            Failure::Rejected(_)
        ));
        assert!(matches!(
            failure(410, br#"{"error":"lookup_expired"}"#),
            Failure::Rejected(_)
        ));
        for code in [401, 403, 404, 409, 410, 422, 503] {
            let err = failure(
                code,
                br#"{"error":"idempotency_conflict","detail":"private"}"#,
            );
            assert!(matches!(err, Failure::Other(_)));
            assert!(!err.message().contains("private"));
        }
    }
}

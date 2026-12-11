use std::{
    fs::File,
    io::{self, Read, Write},
    net::SocketAddr,
    path::PathBuf,
    process::{Command, Stdio},
};

use uuid::Uuid;

use super::Connection;
use crate::{Result, managed::valid_id};

pub(super) struct Client<'a> {
    connection: &'a Connection,
    protocols: &'static str,
    curl: PathBuf,
}

pub(super) struct Response {
    pub status: u16,
    body: Vec<u8>,
}

impl Response {
    pub fn expect_status(&self, expected: u16, action: &str) -> Result<&[u8]> {
        if self.status != expected {
            return Err(io::Error::other(format!(
                "cannot {action}: service returned HTTP {}",
                self.status
            ))
            .into());
        }
        Ok(&self.body)
    }

    pub fn into_body(self, expected: u16, action: &str) -> Result<Vec<u8>> {
        self.expect_status(expected, action)?;
        Ok(self.body)
    }
}

impl<'a> Client<'a> {
    pub fn new(connection: &'a Connection) -> Result<Self> {
        let invalid = || {
            io::Error::other(
                "specify an HTTPS origin with a client certificate and key, or a literal loopback HTTP origin with --allow-insecure-loopback",
            )
        };
        let (scheme, authority) = connection.endpoint.split_once("://").ok_or_else(invalid)?;
        let protocols = match scheme {
            "https"
                if !authority.is_empty()
                    && authority.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric()
                            || matches!(byte, b'.' | b'-' | b':' | b'[' | b']')
                    })
                    && connection.cert.is_some()
                    && connection.key.is_some()
                    && !connection.allow_insecure_loopback =>
            {
                "=https"
            }
            "http"
                if connection.allow_insecure_loopback
                    && authority
                        .parse::<SocketAddr>()
                        .is_ok_and(|address| address.ip().is_loopback()) =>
            {
                "=http"
            }
            _ => return Err(invalid().into()),
        };
        if !valid_id(&connection.agent_id) {
            return Err(io::Error::other("invalid local agent ID").into());
        }
        let curl = match &connection.curl_path {
            Some(path) if path.is_absolute() => path.canonicalize()?,
            Some(_) => return Err(io::Error::other("--curl-path must be absolute").into()),
            None if cfg!(windows) && scheme == "https" => {
                return Err(io::Error::other(
                    "Windows HTTPS requires --curl-path to a trusted OpenSSL curl.exe",
                )
                .into());
            }
            None => PathBuf::from("curl"),
        };
        if cfg!(windows) && scheme == "https" {
            if !curl
                .extension()
                .and_then(|value| value.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            {
                return Err(
                    io::Error::other("--curl-path must point to a Windows executable").into(),
                );
            }
            let version = Command::new(&curl).args(["-q", "--version"]).output()?;
            if !version.status.success() || !uses_openssl(&String::from_utf8_lossy(&version.stdout))
            {
                return Err(io::Error::other(
                    "site HTTPS with separate PEM credentials on Windows requires trusted curl built with OpenSSL",
                ).into());
            }
        }
        Ok(Self {
            connection,
            protocols,
            curl,
        })
    }

    pub fn request(
        &self,
        method: &str,
        path: &str,
        claim_key: Option<Uuid>,
        body: Option<&str>,
        limit: usize,
    ) -> Result<Response> {
        // curl reads the credential from a pipe, never argv, the environment, or
        // a persisted temporary header file. Disable user curlrc and redirects.
        let mut token = String::new();
        File::open(&self.connection.token_file)?
            .take(8193)
            .read_to_string(&mut token)?;
        let token = token.trim_end_matches(['\r', '\n']);
        if token.is_empty()
            || token.len() > 8192
            || !token.bytes().all(|byte| {
                byte.is_ascii_alphanumeric()
                    || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'+' | b'/' | b'=')
            })
        {
            return Err(io::Error::other("invalid bearer credential file").into());
        }
        let mut headers = format!("Authorization: Bearer {token}\n");
        if let Some(key) = claim_key {
            headers.push_str(&format!("Idempotency-Key: {key}\n"));
        }
        let mut command = Command::new(&self.curl);
        command.args([
            "-q",
            "--silent",
            "--globoff",
            "--noproxy",
            "*",
            "--proto",
            self.protocols,
            "--connect-timeout",
            "5",
            "--max-time",
            "30",
            "--max-filesize",
            &limit.to_string(),
            "--request",
            method,
            "--header",
            "@-",
            "--write-out",
            "\n%{http_code}",
            "--url",
            &format!("{}{path}", self.connection.endpoint),
        ]);
        if let (Some(cert), Some(key)) = (&self.connection.cert, &self.connection.key) {
            command.arg("--cert").arg(cert).arg("--key").arg(key);
        }
        if let Some(body) = body {
            headers.push_str("Content-Type: application/json\n");
            command.args(["--data-binary", body]);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let read_result = (|| -> io::Result<Vec<u8>> {
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| io::Error::other("missing curl input pipe"))?;
            stdin.write_all(headers.as_bytes())?;
            drop(stdin);
            let output = child
                .stdout
                .take()
                .ok_or_else(|| io::Error::other("missing curl output pipe"))?;
            let mut bytes = Vec::new();
            output.take((limit + 5) as u64).read_to_end(&mut bytes)?;
            if bytes.len() > limit + 4 {
                return Err(io::Error::other("service response exceeds expected size"));
            }
            Ok(bytes)
        })();
        if read_result.is_err() {
            let _ = child.kill();
        }
        let status = child.wait()?;
        let mut bytes = read_result?;
        if !status.success() {
            return Err(io::Error::other(format!(
                "site service request did not complete (curl {status})"
            ))
            .into());
        }
        let tail = bytes
            .len()
            .checked_sub(4)
            .ok_or_else(|| io::Error::other("missing service response status"))?;
        let status = std::str::from_utf8(&bytes[tail..])?
            .strip_prefix('\n')
            .ok_or_else(|| io::Error::other("missing service response status"))?
            .parse()?;
        bytes.truncate(tail);
        Ok(Response {
            status,
            body: bytes,
        })
    }
}

fn uses_openssl(version: &str) -> bool {
    version.lines().next().is_some_and(|line| {
        line.split_ascii_whitespace()
            .any(|word| word.starts_with("OpenSSL/"))
    })
}

#[cfg(test)]
mod tests {
    use super::uses_openssl;

    #[test]
    fn accepts_only_active_openssl_for_windows_pem_credentials() {
        assert!(uses_openssl("curl 8.23.0 libcurl/8.23.0 OpenSSL/4.1.0"));
        assert!(!uses_openssl("curl 8.23.0 libcurl/8.23.0 Schannel"));
        assert!(!uses_openssl(
            "curl 8.23.0 libcurl/8.23.0 Schannel (OpenSSL/4.1.0)"
        ));
    }
}

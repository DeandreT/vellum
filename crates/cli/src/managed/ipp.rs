use std::{
    collections::BTreeMap,
    io::{self, Read, Seek, Write},
    process::{Command, Stdio},
    thread,
};

use serde_json::{Value, json};

use super::routes::wait_cups;

pub(super) const PRINT_JOB: u16 = 0x0002;
pub(super) const VALIDATE_JOB: u16 = 0x0004;
pub(super) const CANCEL_JOB: u16 = 0x0008;
pub(super) const GET_JOB_ATTRIBUTES: u16 = 0x0009;
pub(super) const GET_PRINTER_ATTRIBUTES: u16 = 0x000b;
pub(super) const GET_PRINTERS: u16 = 0x4002;
pub(super) const NOT_FOUND: u16 = 0x0406;

pub(super) const OPERATION: u8 = 0x01;
pub(super) const JOB: u8 = 0x02;
const END: u8 = 0x03;
pub(super) const PRINTER: u8 = 0x04;

pub(super) const INTEGER: u8 = 0x21;
pub(super) const BOOLEAN: u8 = 0x22;
const ENUM: u8 = 0x23;
const RESOLUTION: u8 = 0x32;
pub(super) const NAME: u8 = 0x42;
pub(super) const KEYWORD: u8 = 0x44;
pub(super) const URI: u8 = 0x45;
const CHARSET: u8 = 0x47;
const LANGUAGE: u8 = 0x48;
pub(super) const MIME: u8 = 0x49;

const REQUEST_ID: [u8; 4] = [0, 0, 0, 1];
const MAX_RESPONSE: u64 = 2 * 1024 * 1024;

pub(super) type Attributes = BTreeMap<String, Value>;

pub(super) struct Request {
    http_url: String,
    ipp_uri: String,
    socket: Option<String>,
    tls: bool,
    bytes: Vec<u8>,
}

pub(super) struct Response {
    status: u16,
    groups: Vec<(u8, Attributes)>,
}

impl Request {
    /// `server` and `resource` are already validated against the route policy.
    pub fn new(server: &str, tls: bool, resource: &str, operation: u16) -> io::Result<Self> {
        let (authority, socket) = if server.starts_with('/') {
            ("localhost:631".to_owned(), Some(server.to_owned()))
        } else if server.contains(':') {
            (server.to_owned(), None)
        } else {
            (format!("{server}:631"), None)
        };
        let suffix = if tls { "s" } else { "" };
        let authority_path = format!("{authority}{resource}");
        let mut request = Self {
            http_url: format!("http{suffix}://{authority_path}"),
            ipp_uri: format!("ipp{suffix}://{authority_path}"),
            socket,
            tls,
            bytes: Vec::new(),
        };
        request.bytes.extend([2, 0]);
        request.bytes.extend(operation.to_be_bytes());
        request.bytes.extend(REQUEST_ID);
        request.group(OPERATION);
        request.attribute(CHARSET, "attributes-charset", b"utf-8")?;
        request.attribute(LANGUAGE, "attributes-natural-language", b"en")?;
        Ok(request)
    }

    pub fn target(&mut self) -> io::Result<()> {
        let uri = self.ipp_uri.clone();
        self.attribute(URI, "printer-uri", uri.as_bytes())
    }

    pub fn user(&mut self) -> io::Result<()> {
        // This is a claimed IPP user name. Protected queues must authenticate
        // and authorize the request using their own policy.
        let user = Command::new("id").arg("-un").output()?;
        if !user.status.success() {
            return Err(io::Error::other("cannot determine the local CUPS user"));
        }
        let name = std::str::from_utf8(&user.stdout)
            .map_err(io::Error::other)?
            .trim_end();
        if name.is_empty() || name.chars().any(char::is_control) {
            return Err(io::Error::other("invalid local CUPS user name"));
        }
        self.attribute(NAME, "requesting-user-name", name.as_bytes())
    }

    pub fn group(&mut self, group: u8) {
        self.bytes.push(group);
    }

    pub fn attribute(&mut self, tag: u8, name: &str, data: &[u8]) -> io::Result<()> {
        self.bytes.push(tag);
        self.field(name.as_bytes())?;
        self.field(data)
    }

    fn field(&mut self, field: &[u8]) -> io::Result<()> {
        let length = u16::try_from(field.len()).map_err(io::Error::other)?;
        self.bytes.extend(length.to_be_bytes());
        self.bytes.extend(field);
        Ok(())
    }

    pub fn requested(&mut self, attributes: &[&str]) -> io::Result<()> {
        let mut name = "requested-attributes";
        for attribute in attributes {
            self.attribute(KEYWORD, name, attribute.as_bytes())?;
            name = "";
        }
        Ok(())
    }

    pub fn send(mut self, document: &[u8]) -> io::Result<Response> {
        self.bytes.push(END);
        let mut input = tempfile::tempfile()?;
        input.write_all(&self.bytes)?;
        input.write_all(document)?;
        input.rewind()?;
        let mut errors = tempfile::tempfile()?;
        let mut curl = Command::new("curl");
        curl.args([
            // Ignore the user's curlrc (it could disable TLS verification or add redirects).
            "-q",
            "--silent",
            "--show-error",
            "--fail",
            "--noproxy",
            "*",
            "--globoff",
            "--connect-timeout",
            "5",
            "--max-time",
            "20",
            "--max-filesize",
            "2097152",
            "--header",
            "Content-Type: application/ipp",
            "--header",
            "Expect:",
            "--data-binary",
            "@-",
            "--proto",
            if self.tls { "=https" } else { "=http" },
        ]);
        if let Some(path) = self.socket {
            curl.args(["--unix-socket", &path]);
        }
        if self.tls {
            // HTTPS validation is against curl's configured CA store.
            // Passwords, if required, come from the operator's local netrc, never the route.
            if let Some(netrc) = std::env::var_os("VELLUM_CUPS_NETRC") {
                curl.arg("--netrc-file").arg(netrc);
            }
        }
        curl.arg(self.http_url)
            .stdin(Stdio::from(input))
            .stdout(Stdio::piped())
            .stderr(Stdio::from(errors.try_clone()?));
        let mut child = curl
            .spawn()
            .map_err(|error| io::Error::other(format!("cannot start curl: {error}")))?;
        let output = child.stdout.take().ok_or_else(invalid)?;
        // Older curl releases only enforce --max-filesize when the server
        // supplied a length. Close the bounded pipe even for chunked replies.
        let (status, bytes) = thread::scope(|scope| {
            let reader = scope.spawn(move || {
                let mut bytes = Vec::new();
                output.take(MAX_RESPONSE + 1).read_to_end(&mut bytes)?;
                Ok::<_, io::Error>(bytes)
            });
            let status = wait_cups(&mut child);
            let bytes = reader
                .join()
                .map_err(|_| io::Error::other("CUPS response reader failed"))??;
            Ok::<_, io::Error>((status?, bytes))
        })?;
        if bytes.len() as u64 > MAX_RESPONSE {
            return Err(io::Error::other("CUPS response exceeds the maximum size"));
        }
        if !status.success() {
            errors.rewind()?;
            let mut detail = Vec::new();
            errors.take(2048).read_to_end(&mut detail)?;
            return Err(io::Error::other(format!(
                "CUPS HTTP request failed ({status}): {}",
                String::from_utf8_lossy(&detail).trim()
            )));
        }
        Response::parse(&bytes)
    }
}

impl Response {
    fn parse(bytes: &[u8]) -> io::Result<Self> {
        let mut cursor = bytes;
        let header = take(&mut cursor, 8)?;
        if !matches!(header[0], 1 | 2) || header[4..] != REQUEST_ID {
            return Err(invalid());
        }
        let status = u16::from_be_bytes([header[2], header[3]]);
        let mut groups = Vec::new();
        let mut key = "";
        loop {
            let tag = take(&mut cursor, 1)?[0];
            match tag {
                END if cursor.is_empty() => return Ok(Self { status, groups }),
                END | 0 | 0x7f => return Err(invalid()),
                delimiter if delimiter < 0x10 => {
                    groups.push((delimiter, Attributes::new()));
                    key = "";
                }
                _ => {
                    let group = groups.last_mut().ok_or_else(invalid)?;
                    let name = field(&mut cursor)?;
                    let data = field(&mut cursor)?;
                    if !name.is_empty() {
                        key = std::str::from_utf8(name).map_err(io::Error::other)?;
                    }
                    // Collection members use empty names and must not be
                    // mistaken for additional values of a requested attribute.
                    if tag == 0x34 {
                        skip_collection(&mut cursor)?;
                        continue;
                    }
                    if key.is_empty() {
                        return Err(invalid());
                    }
                    if let Some(value) = decode(tag, data) {
                        insert(&mut group.1, key, value, name.is_empty())?;
                    }
                }
            }
        }
    }

    /// Validate-Job and control calls require an exact success status.
    pub fn check(&self, allowed: &[u16]) -> io::Result<()> {
        if allowed.contains(&self.status) {
            return Ok(());
        }
        let message = self
            .groups
            .first()
            .and_then(|(_, attrs)| attrs.get("status-message"))
            .and_then(Value::as_str)
            .unwrap_or("");
        Err(io::Error::other(format!(
            "CUPS IPP status 0x{:04x}: {message}",
            self.status
        )))
    }

    pub fn accepted_job(&self) -> io::Result<u32> {
        if self.status > 0x00ff {
            self.check(&[0])?;
        }
        self.groups
            .iter()
            .find(|(tag, _)| *tag == JOB)
            .and_then(|(_, attrs)| attrs.get("job-id"))
            .and_then(Value::as_u64)
            .and_then(|id| u32::try_from(id).ok())
            .filter(|&id| id > 0)
            .ok_or_else(|| io::Error::other("CUPS did not return a job ID"))
    }

    pub fn records(self, group: u8, names: &[&str]) -> Vec<Attributes> {
        self.groups
            .into_iter()
            .filter(|(tag, _)| *tag == group)
            .map(|(_, mut attributes)| {
                attributes.retain(|name, _| names.contains(&name.as_str()));
                attributes
            })
            .filter(|attributes| !attributes.is_empty())
            .collect()
    }
}

fn take<'a>(bytes: &mut &'a [u8], amount: usize) -> io::Result<&'a [u8]> {
    let (head, rest) = bytes.split_at_checked(amount).ok_or_else(invalid)?;
    *bytes = rest;
    Ok(head)
}

fn field<'a>(bytes: &mut &'a [u8]) -> io::Result<&'a [u8]> {
    let length = take(bytes, 2)?;
    take(bytes, u16::from_be_bytes([length[0], length[1]]) as usize)
}

fn skip_collection(bytes: &mut &[u8]) -> io::Result<()> {
    let mut depth = 1;
    while depth > 0 {
        let tag = take(bytes, 1)?[0];
        if !(0x10..0x7f).contains(&tag) {
            return Err(invalid());
        }
        field(bytes)?;
        field(bytes)?;
        match tag {
            0x34 => depth += 1,
            0x37 => depth -= 1,
            _ => {}
        }
    }
    Ok(())
}

fn decode(tag: u8, data: &[u8]) -> Option<Value> {
    match tag {
        INTEGER | ENUM => Some(json!(i32::from_be_bytes(data.try_into().ok()?))),
        BOOLEAN if matches!(data, [0] | [1]) => Some(json!(data[0] != 0)),
        RESOLUTION if data.len() == 9 => Some(json!({
            "x": i32::from_be_bytes(data[..4].try_into().ok()?),
            "y": i32::from_be_bytes(data[4..8].try_into().ok()?),
            "unit": match data[8] { 3 => "dpi", 4 => "dpcm", _ => return None },
        })),
        0x41..=0x49 => Some(json!(std::str::from_utf8(data).ok()?)),
        0x35 | 0x36 => {
            let mut fields = data;
            field(&mut fields).ok()?; // The language code precedes the text.
            let value = field(&mut fields).ok()?;
            fields
                .is_empty()
                .then(|| json!(std::str::from_utf8(value).ok()))
                .filter(|value| !value.is_null())
        }
        _ => None,
    }
}

fn insert(group: &mut Attributes, key: &str, value: Value, additional: bool) -> io::Result<()> {
    if let Some(first) = group.get_mut(key) {
        if !additional {
            return Err(invalid());
        }
        if let Value::Array(items) = first {
            items.push(value);
        } else {
            *first = Value::Array(vec![std::mem::take(first), value]);
        }
    } else {
        group.insert(key.to_owned(), value);
    }
    Ok(())
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid CUPS IPP response")
}

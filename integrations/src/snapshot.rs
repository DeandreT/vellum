use std::{
    fs::{self, File},
    io::{self, Read, Seek},
    path::Path,
    process::{Command, Stdio},
};

use tempfile::NamedTempFile;
use thiserror::Error;
use ureq::http::Uri;

pub(crate) const MAX_SNAPSHOT_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum SnapshotError {
    #[error("could not retain source snapshot: {0}")]
    Io(#[from] io::Error),
    #[error("source snapshot exceeds 64 MiB")]
    TooLarge,
    #[error("scheduled source must be a regular file")]
    NotFile,
    #[error("scheduled source changed while being copied")]
    Changed,
    #[error(
        "expected an SFTP source URL with an absolute path and no credentials, query or fragment"
    )]
    SftpUrl,
    #[error("SFTP requires a username and a base64 SHA-256 host-key pin")]
    SftpIdentity,
    #[error("SFTP snapshot transfer failed ({0})")]
    SftpTransfer(std::process::ExitStatus),
}

pub(crate) struct Snapshot<'a> {
    temporary: NamedTempFile,
    destination: &'a Path,
    #[cfg(unix)]
    parent: &'a Path,
}

impl<'a> Snapshot<'a> {
    pub(crate) fn new(destination: &'a Path) -> io::Result<Self> {
        if destination.try_exists()? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "source snapshot already exists",
            ));
        }
        let parent = destination
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        Ok(Self {
            temporary: NamedTempFile::new_in(parent)?,
            destination,
            #[cfg(unix)]
            parent,
        })
    }

    pub(crate) fn copy(&mut self, input: impl Read, limit: u64) -> io::Result<u64> {
        io::copy(&mut input.take(limit + 1), &mut self.temporary)
    }

    pub(crate) fn publish(mut self) -> io::Result<File> {
        self.temporary.as_file().sync_all()?;
        self.temporary.as_file_mut().rewind()?;
        let retained = self
            .temporary
            .persist_noclobber(self.destination)
            .map_err(|error| error.error)?;
        #[cfg(unix)]
        File::open(self.parent)?.sync_all()?;
        Ok(retained)
    }
}

/// Retain a scheduler-selected input published by an atomic rename.
pub fn retain_file_snapshot(source: &Path, destination: &Path) -> Result<File, SnapshotError> {
    let mut snapshot = Snapshot::new(destination)?;
    if !fs::symlink_metadata(source)?.is_file() {
        return Err(SnapshotError::NotFile);
    }
    let mut input = File::open(source)?;
    let before = input.metadata()?;
    if !before.is_file() {
        return Err(SnapshotError::NotFile);
    }
    if before.len() > MAX_SNAPSHOT_BYTES {
        return Err(SnapshotError::TooLarge);
    }
    let count = snapshot.copy(&mut input, before.len())?;
    let after = input.metadata()?;
    if count != before.len()
        || after.len() != before.len()
        || after.modified()? != before.modified()?
    {
        return Err(SnapshotError::Changed);
    }
    Ok(snapshot.publish()?)
}

/// Retain a scheduled, SSH host-key-pinned SFTP export using SFTP-enabled curl.
pub fn fetch_sftp_snapshot(
    url: &str,
    user: &str,
    key: &Path,
    host_sha256: &str,
    destination: &Path,
) -> Result<File, SnapshotError> {
    let uri = url.parse::<Uri>().map_err(|_| SnapshotError::SftpUrl)?;
    if uri.scheme_str() != Some("sftp")
        || !uri
            .authority()
            .is_some_and(|host| !host.as_str().contains('@'))
        || !uri.path().starts_with('/')
        || uri.path().ends_with('/')
        || uri.query().is_some()
        || url.contains('#')
    {
        return Err(SnapshotError::SftpUrl);
    }
    if user.is_empty()
        || !user
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
        || !host_sha256.strip_suffix('=').is_some_and(|hash| {
            hash.len() == 43
                && hash
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"+/".contains(&byte))
        })
    {
        return Err(SnapshotError::SftpIdentity);
    }

    let mut snapshot = Snapshot::new(destination)?;
    let mut process = Command::new("curl")
        .args([
            "-q",
            "--silent",
            "--globoff",
            "--proxy",
            "",
            "--proto",
            "=sftp",
            "--connect-timeout",
            "10",
            "--max-time",
            "60",
            "--max-filesize",
        ])
        .arg(MAX_SNAPSHOT_BYTES.to_string())
        .args(["--hostpubsha256", host_sha256, "--user"])
        .arg(format!("{user}:"))
        .arg("--key")
        .arg(key)
        .args(["--url", url])
        .env_remove("SSH_AUTH_SOCK")
        .env_remove("SSH_AGENT_PID")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let result = process
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("SFTP process has no output stream"))
        .map_err(SnapshotError::Io)
        .and_then(|input| {
            let count = snapshot.copy(input, MAX_SNAPSHOT_BYTES)?;
            if count > MAX_SNAPSHOT_BYTES {
                return Err(SnapshotError::TooLarge);
            }
            Ok(())
        });
    if result.is_err() {
        let _ = process.kill();
    }
    let status = process.wait()?;
    result?;
    if !status.success() {
        return Err(SnapshotError::SftpTransfer(status));
    }
    Ok(snapshot.publish()?)
}

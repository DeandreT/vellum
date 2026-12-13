use std::{
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
};

use super::{Journal, Result, Selection, Uuid, json_file, print_with};

// One connection, one binary UUID followed by EOF. The socket's permissions
// select the operator group; only agent configuration names files or routes.
pub(super) fn select(socket: &Path, job: Uuid) -> Result<()> {
    let mut stream = UnixStream::connect(socket)?;
    stream.write_all(job.as_bytes())?;
    stream.shutdown(Shutdown::Write)?;
    let mut reply = [0; 1];
    if stream.read_exact(&mut reply).is_err() || reply != [1] {
        return Err(
            io::Error::other("offline submission not confirmed; check with the agent").into(),
        );
    }
    crate::stdout(&serde_json::json!({"job_id": job, "submitted": true}))
}

pub(super) fn accept(
    mut input: impl Read,
    mut output: impl Write,
    journal: &Path,
    routes: &Path,
    allow: &[PathBuf],
) -> Result<()> {
    let mut id = [0; 16];
    input.read_exact(&mut id)?;
    if input.read(&mut [0])? != 0 {
        return Err(io::Error::other("expected one offline job ID").into());
    }
    for file in allow {
        let selection: Selection = json_file(file)?;
        if selection.job_id == Uuid::from_bytes(id) {
            // Do not return journal entries, destination details or printer
            // diagnostics to the operator. Errors stay on the agent's stderr.
            print_with(
                &mut Journal::open(journal)?,
                &json_file(routes)?,
                &selection,
                |_| Ok(()),
            )?;
            output.write_all(&[1])?;
            return Ok(());
        }
    }
    Err(io::Error::other("order is not on the operator allowlist").into())
}

use std::{
    collections::BTreeSet,
    env,
    io::{Read, Write},
    process::{Command, Stdio},
};

use serde::{Deserialize, Serialize};

use crate::{BatchError, Mapping};

use super::{ReadCommand, Row, Snapshot, error};

const MAX_BRIDGE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_REQUEST_BYTES: usize = 128 * 1024;

#[derive(Serialize)]
struct Request<'a> {
    server: &'a str,
    catalog: &'a str,
    relation: &'a str,
    key_column: &'a str,
    key: &'a str,
    columns: BTreeSet<&'a str>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    columns: Vec<String>,
    rows: Vec<Row>,
}

pub(super) fn read(
    server: &str,
    catalog: &str,
    command: &ReadCommand,
    mapping: &Mapping,
) -> Result<Snapshot, BatchError> {
    // The bridge is a shipped peer of the integration executable. Do not
    // resolve it through PATH or let intake configuration replace it.
    let bridge = env::current_exe()
        .map_err(|_| error("cannot locate the integration executable"))?
        .with_file_name("Vellum.OleDbBridge.exe");
    let request = serde_json::to_vec(&Request {
        server,
        catalog,
        relation: &command.relation,
        key_column: &command.key_column,
        key: &command.key,
        columns: mapping
            .columns()
            .chain(std::iter::once(command.key_column.as_str()))
            .collect(),
    })
    .map_err(|_| error("cannot encode OLE DB bridge request"))?;
    if request.len() > MAX_REQUEST_BYTES {
        return Err(error("OLE DB bridge request exceeded 128 KiB"));
    }
    let mut child = Command::new(bridge)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| error("cannot start the adjacent native Windows OLE DB bridge"))?;
    let read = (|| {
        child
            .stdin
            .take()
            .ok_or_else(|| error("OLE DB bridge input pipe missing"))?
            .write_all(&request)
            .map_err(|_| error("cannot write OLE DB bridge request"))?;
        let mut response = Vec::new();
        child
            .stdout
            .take()
            .ok_or_else(|| error("OLE DB bridge output pipe missing"))?
            .take(MAX_BRIDGE_BYTES + 1)
            .read_to_end(&mut response)
            .map_err(|_| error("cannot read OLE DB bridge response"))?;
        if response.len() as u64 > MAX_BRIDGE_BYTES {
            return Err(error("OLE DB bridge response exceeded 32 MiB"));
        }
        Ok(response)
    })();
    if read.is_err() {
        let _ = child.kill();
    }
    let status = child.wait();
    let payload = read?;
    if !status.is_ok_and(|status| status.success()) {
        return Err(error("OLE DB bridge did not complete the read transaction"));
    }
    let response: Response =
        serde_json::from_slice(&payload).map_err(|_| error("invalid OLE DB bridge response"))?;
    let mut snapshot = Snapshot::new(response.columns, command, mapping)?;
    for row in response.rows {
        snapshot.push(command, row)?;
    }
    Ok(snapshot)
}

use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use ir::Sha256Digest;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::Entry;

const MAGIC: &[u8] = b"VellumCapture\0\x01";
pub(super) const HEADER_LEN: u64 = (MAGIC.len() + 16) as u64;
pub(super) const TAG_LEN: u64 = 64;

pub(super) fn check_payload_size(bytes: usize) -> io::Result<()> {
    if !(1..=formats::MAX_INPUT_BYTES).contains(&bytes) {
        return Err(io::Error::other(
            "prepared print payload must be nonempty and at most 64 MiB",
        ));
    }
    Ok(())
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Pair {
    pub id: Uuid,
    pub ledger: PathBuf,
}

impl Pair {
    pub fn prepare(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(io::Error::other(
                "use an absolute path to the preallocated capture ledger",
            ));
        }
        let ledger = path.canonicalize()?;
        let mut file = open_existing(&ledger, true)?;
        if file.metadata()?.len() != 0 {
            return Err(io::Error::other(
                "prepare requires an existing empty capture ledger",
            ));
        }
        let id = Uuid::new_v4();
        file.write_all(MAGIC)?;
        file.write_all(id.as_bytes())?;
        file.sync_all()?;
        Ok(Self { id, ledger })
    }

    pub fn len(&self) -> io::Result<u64> {
        Ok(self.open(false)?.metadata()?.len())
    }

    pub fn open_writer(&self) -> io::Result<File> {
        self.open(true)
    }

    pub fn sync_interrupted_tail(&self, committed_end: u64) -> io::Result<u64> {
        let len = self.len()?;
        if len <= committed_end {
            return Ok(len);
        }
        // Recovery may see bytes that the previous process never flushed.
        let file = self.open_writer()?;
        let len = file.metadata()?.len();
        file.sync_all()?;
        Ok(len)
    }

    pub fn append(
        &self,
        mut file: &File,
        entry: &Entry,
        expected_offset: u64,
        bytes: &[u8],
    ) -> io::Result<u64> {
        let offset = file.seek(SeekFrom::End(0))?;
        if offset != expected_offset {
            return Err(io::Error::other(
                "prepared capture ledger changed before possible handoff",
            ));
        }
        let tag = self.tag(entry, offset)?;
        file.write_all(tag.as_str().as_bytes())?;
        #[cfg(test)]
        super::journal::restart::checkpoint("tag");
        file.write_all(bytes)?;
        file.sync_all()?;
        #[cfg(test)]
        super::journal::restart::checkpoint("capture");
        Ok(offset)
    }

    pub fn read(&self, entry: &Entry, ledger_id: Uuid, offset: u64) -> io::Result<Vec<u8>> {
        let payload = &entry.payload;
        if ledger_id != self.id || offset < HEADER_LEN {
            return Err(io::Error::other(
                "capture range does not belong to this prepared ledger",
            ));
        }
        check_payload_size(payload.bytes)?;
        let mut file = self.open(false)?;
        file.seek(SeekFrom::Start(offset))?;
        let mut tag = [0; TAG_LEN as usize];
        file.read_exact(&mut tag)?;
        if tag.as_slice() != self.tag(entry, offset)?.as_str().as_bytes() {
            return Err(io::Error::other(
                "capture range does not match its recorded job and attempt",
            ));
        }
        let mut bytes = vec![0; payload.bytes];
        file.read_exact(&mut bytes)?;
        if Sha256Digest::of(&bytes) != payload.sha256 {
            return Err(io::Error::other(
                "prepared capture bytes do not match the recorded digest",
            ));
        }
        Ok(bytes)
    }

    fn tag(&self, entry: &Entry, offset: u64) -> io::Result<Sha256Digest> {
        let identity = serde_json::to_vec(&(
            self.id,
            offset,
            &entry.job_id,
            entry.attempt_id,
            entry.payload.format,
            entry.payload.bytes,
            &entry.payload.sha256,
        ))?;
        Ok(Sha256Digest::of(&identity))
    }

    fn open(&self, writable: bool) -> io::Result<File> {
        let mut file = open_existing(&self.ledger, writable)?;
        let mut header = [0; HEADER_LEN as usize];
        file.read_exact(&mut header).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("cannot read prepared capture ledger header: {error}"),
            )
        })?;
        if &header[..MAGIC.len()] != MAGIC || &header[MAGIC.len()..] != self.id.as_bytes() {
            return Err(io::Error::other(
                "prepared capture ledger does not match this journal",
            ));
        }
        Ok(file)
    }
}

fn open_existing(path: &Path, writable: bool) -> io::Result<File> {
    if !path.metadata()?.is_file() {
        return Err(io::Error::other(
            "prepared capture ledger must be a regular file",
        ));
    }
    let file = OpenOptions::new().read(true).write(writable).open(path)?;
    let lock = if writable {
        file.try_lock()
    } else {
        file.try_lock_shared()
    };
    lock.map_err(|error| {
        io::Error::other(format!("cannot lock prepared capture ledger: {error}"))
    })?;
    Ok(file)
}

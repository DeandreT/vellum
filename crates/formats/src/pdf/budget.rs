use std::{cell::Cell, io, rc::Rc};

use crate::FormatError;

// Budget retained streams and drawing work separately from the final serialized file.
pub(super) const WORK_BYTES: usize = 64 * 1024 * 1024;
pub(super) const OUTPUT_BYTES: usize = 32 * 1024 * 1024;

const LIMIT: &str =
    "sheet PDF exceeds the export limit; export fewer records at a time or simplify the artwork";

pub(super) fn exceeded() -> FormatError {
    FormatError::render("sheet PDF", LIMIT)
}

#[derive(Clone)]
pub(crate) struct Budget(Rc<Cell<usize>>);

impl Budget {
    pub(super) fn new(bytes: usize) -> Self {
        Self(Rc::new(Cell::new(bytes)))
    }

    pub(crate) fn spend(&self, bytes: usize) -> Result<(), FormatError> {
        self.0
            .get()
            .checked_sub(bytes)
            .map(|remaining| self.0.set(remaining))
            .ok_or_else(exceeded)
    }
}

pub(super) struct LimitedOutput {
    pub(super) bytes: Vec<u8>,
    pub(super) limit: usize,
}

impl io::Write for LimitedOutput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let end = self.bytes.len().saturating_add(bytes.len());
        if end > self.limit {
            return Err(io::Error::other(LIMIT));
        }
        if end > self.bytes.capacity() {
            let capacity = end.max(self.bytes.capacity() * 2).min(self.limit);
            self.bytes
                .try_reserve_exact(capacity - self.bytes.len())
                .map_err(|_| io::Error::other(LIMIT))?;
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

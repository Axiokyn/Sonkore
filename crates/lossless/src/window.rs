//! The stretch of a file being read, for the formats whose blocks are found
//! only by looking for them (FLAC, TAK).

use crate::{Input, Result, read_up_to};
use std::io::SeekFrom;

/// Read at a time.
pub const CHUNK: usize = 64 << 10;

pub struct Window {
    source: Input,
    /// What is read of the file from `from` on, used up to `read`.
    buffer: Vec<u8>,
    from: u64,
    read: usize,
}

impl Window {
    pub fn new(source: Input) -> Window {
        Window { source, buffer: Vec::new(), from: 0, read: 0 }
    }

    pub fn restart(&mut self, at: u64) -> Result<()> {
        self.source.seek(SeekFrom::Start(at))?;
        self.buffer.clear();
        (self.from, self.read) = (at, 0);
        Ok(())
    }

    /// Where in the file the next byte is.
    pub fn position(&self) -> u64 {
        self.from + self.read as u64
    }

    /// Has `wanted` bytes ahead, or what is left of the file.
    pub fn fill(&mut self, wanted: usize) -> Result<bool> {
        if self.buffer.len() - self.read >= wanted {
            return Ok(true);
        }
        self.buffer.drain(..self.read);
        self.from += self.read as u64;
        self.read = 0;
        let had = self.buffer.len();
        self.buffer.resize(wanted.next_multiple_of(CHUNK), 0);
        let got = read_up_to(&mut self.source, &mut self.buffer[had..])?;
        self.buffer.truncate(had + got);
        Ok(self.buffer.len() >= wanted)
    }

    /// What is read and not used yet.
    pub fn ahead(&self) -> &[u8] {
        &self.buffer[self.read..]
    }

    pub fn skip(&mut self, bytes: usize) {
        self.read = (self.read + bytes).min(self.buffer.len());
    }

    /// Goes to the next two bytes that `is_sync`; None when no more are read
    /// (the last byte stays: it may be the first of the two).
    pub fn sync(&mut self, is_sync: impl Fn(&[u8]) -> bool) -> Option<()> {
        match self.ahead().windows(2).position(is_sync) {
            Some(at) => {
                self.read += at;
                Some(())
            }
            None => {
                self.read = self.buffer.len().saturating_sub(1).max(self.read);
                None
            }
        }
    }
}

//! A file read by position: whoever reads says where, so no cursor has to be
//! kept right between the parts of a container.

use std::io::SeekFrom;

use sonkore_lossless::{Error, Input, Result};

/// What a jump reads (a header, usually), and what reading on reads.
const JUMP: usize = 8 << 10;
const ONWARD: usize = 64 << 10;

pub struct Reader {
    source: Input,
    length: u64,
    /// The stretch of the file at `start`.
    buffer: Vec<u8>,
    start: u64,
}

impl Reader {
    pub fn new(mut source: Input) -> Result<Reader> {
        let length = source.seek(SeekFrom::End(0))?;
        Ok(Reader { source, length, buffer: Vec::new(), start: 0 })
    }

    pub fn into_source(self) -> Input {
        self.source
    }

    pub fn length(&self) -> u64 {
        self.length
    }

    /// The `n` bytes at `at`; fewer where the file ends. (Never more memory
    /// than the file has bytes, whatever `n` says.)
    pub fn get(&mut self, at: u64, n: usize) -> Result<&[u8]> {
        let n = self.length.saturating_sub(at).min(n as u64) as usize;
        if n == 0 {
            return Ok(&[]);
        }
        let end = self.start + self.buffer.len() as u64;
        if at < self.start || at + n as u64 > end {
            let onward = (self.start..=end).contains(&at) && !self.buffer.is_empty();
            if onward {
                self.buffer.drain(..(at - self.start) as usize);
            } else {
                self.buffer.clear();
            }
            self.start = at;
            let left = (self.length - at) as usize;
            let wanted = n.max(if onward { ONWARD } else { JUMP }).min(left);
            self.fill(wanted)?;
        }
        let from = (at - self.start) as usize;
        Ok(&self.buffer[from..self.buffer.len().min(from + n)])
    }

    fn fill(&mut self, wanted: usize) -> Result<()> {
        let mut held = self.buffer.len();
        self.source.seek(SeekFrom::Start(self.start + held as u64))?;
        self.buffer.resize(wanted, 0);
        while held < wanted {
            match self.source.read(&mut self.buffer[held..]) {
                Ok(0) => break,
                Ok(n) => held += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => {
                    self.buffer.truncate(held);
                    return Err(e.into());
                }
            }
        }
        self.buffer.truncate(held);
        Ok(())
    }

    /// The `n` bytes at `at`, or an error where the file ends before.
    pub fn exact(&mut self, at: u64, n: usize) -> Result<&[u8]> {
        let got = self.get(at, n)?;
        if got.len() < n { Err(Error::Invalid("the file is cut short".into())) } else { Ok(got) }
    }
}

/// Numbers inside a piece of a file; `None` past its end.
pub trait Bytes {
    fn piece(&self, at: usize, n: usize) -> Option<&[u8]>;

    fn number<const N: usize>(&self, at: usize) -> Option<[u8; N]> {
        self.piece(at, N)?.try_into().ok()
    }
    fn be16(&self, at: usize) -> Option<u16> {
        self.number(at).map(u16::from_be_bytes)
    }
    fn be32(&self, at: usize) -> Option<u32> {
        self.number(at).map(u32::from_be_bytes)
    }
    fn be64(&self, at: usize) -> Option<u64> {
        self.number(at).map(u64::from_be_bytes)
    }
    fn le16(&self, at: usize) -> Option<u16> {
        self.number(at).map(u16::from_le_bytes)
    }
    fn le32(&self, at: usize) -> Option<u32> {
        self.number(at).map(u32::from_le_bytes)
    }
    fn le64(&self, at: usize) -> Option<u64> {
        self.number(at).map(u64::from_le_bytes)
    }
}

impl Bytes for [u8] {
    fn piece(&self, at: usize, n: usize) -> Option<&[u8]> {
        self.get(at..at.checked_add(n)?)
    }
}

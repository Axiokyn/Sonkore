//! What a syncframe says before its sound.

use crate::Error;
use crate::bits::Bits;
use crate::tables::{BIT_RATES, FRAME_WORDS, RATES};

/// Bytes from which [`Header::parse`] reads all it needs.
const HEAD: usize = 8;

/// The header of one syncframe. Files without a container (`.ac3`, `.eac3`,
/// `.ec3`) are these one after another; a packet for the
/// [`Decoder`](crate::Decoder) goes from one that [`starts`](Header::starts)
/// one up to the next.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Header {
    /// Bytes of the whole syncframe.
    pub len: usize,
    pub rate: u32,
    /// Frames of sound: 256 for each of its blocks.
    pub frames: usize,
    /// E-AC-3.
    pub enhanced: bool,
    /// Its channels add to those of the independent substream before it, or
    /// take their place.
    pub dependent: bool,
    pub substream: u8,
    /// Which channels there are, besides the low frequency one (`acmod`): 0 is
    /// two of mono, 1 C, 2 L R, 3 L C R, 4 L R S, 5 L C R S, 6 L R Ls Rs, 7
    /// L C R Ls Rs.
    pub mode: u8,
    /// With a low frequency channel.
    pub lfe: bool,
    pub bit_rate: u32,
    /// The two bytes of each word are the other way round.
    pub swapped: bool,
}

impl Header {
    /// Reads it from its first bytes: 8 are enough.
    pub fn parse(head: &[u8]) -> Option<Header> {
        let mut head = *head.first_chunk::<HEAD>()?;
        let swapped = head[..2] == [0x77, 0x0b];
        if swapped {
            head.as_chunks_mut::<2>().0.iter_mut().for_each(|word| word.reverse());
        }
        if head[..2] != [0x0b, 0x77] {
            return None;
        }
        let start = Start::read(&mut Bits::new(&head)).ok()?;
        Some(Header { swapped, ..start.header })
    }

    /// Channels coded in it.
    pub fn channels(&self) -> usize {
        full(self.mode) + usize::from(self.lfe)
    }

    /// Whether a packet starts here: at each syncframe of the first programme
    /// that does not lean on another.
    pub fn starts(&self) -> bool {
        !self.dependent && self.substream == 0
    }
}

/// Channels of full bandwidth of each mode.
pub fn full(mode: u8) -> usize {
    [2, 1, 2, 3, 3, 4, 4, 5][usize::from(mode & 7)]
}

/// The start of a syncframe, up to where the two formats part.
struct Start {
    header: Header,
    /// Which of the three sampling rates, before halving it.
    code: usize,
    /// How many times it is halved.
    halved: u32,
    /// What kind of substream (`strmtyp`).
    kind: u8,
}

impl Start {
    /// `bits` starts at the sync word, already looked at.
    fn read(bits: &mut Bits) -> Result<Start, Error> {
        let bsid = {
            let mut ahead = bits.clone();
            ahead.skip(32);
            ahead.skip(8);
            ahead.get(5) as u8
        };
        bits.skip(16);
        if bsid > 16 {
            Err(Error::Invalid("not AC-3"))
        } else if bsid > 10 {
            Start::enhanced(bits)
        } else {
            Start::plain(bits, bsid)
        }
    }

    fn plain(bits: &mut Bits, bsid: u8) -> Result<Start, Error> {
        bits.skip(16);
        let code = bits.get(2) as usize;
        let size = bits.get(6) as usize;
        let (Some(rate), Some(words)) = (RATES.get(code), FRAME_WORDS.get(size)) else {
            return Err(Error::Invalid("not AC-3"));
        };
        bits.skip(5 + 3);
        let mode = bits.get(3) as u8;
        if mode == 2 {
            bits.skip(2);
        } else {
            // How to mix down the centre and the surround.
            bits.skip(2 * u32::from(mode & 1 != 0 && mode != 1) + 2 * u32::from(mode & 4 != 0));
        }
        let lfe = bits.bit();
        let halved = u32::from(bsid.max(8) - 8);
        let header = Header {
            len: usize::from(words[code]) * 2,
            rate: rate >> halved,
            frames: 6 * 256,
            enhanced: false,
            dependent: false,
            substream: 0,
            mode,
            lfe,
            bit_rate: u32::from(BIT_RATES[size / 2]) * 1000 >> halved,
            swapped: false,
        };
        Ok(Start { header, code, halved, kind: 0 })
    }

    fn enhanced(bits: &mut Bits) -> Result<Start, Error> {
        let kind = bits.get(2) as u8;
        let substream = bits.get(3) as u8;
        let len = (bits.get(11) as usize + 1) * 2;
        let mut code = bits.get(2) as usize;
        let more = bits.get(2) as usize;
        let mut blocks = [1, 2, 3, 6][more];
        let mut halved = 0;
        if code == 3 {
            (code, blocks, halved) = (more, 6, 1);
        }
        let mode = bits.get(3) as u8;
        let lfe = bits.bit();
        bits.skip(5);
        let Some(rate) = RATES.get(code).filter(|_| kind != 3 && len > HEAD) else {
            return Err(Error::Invalid("not E-AC-3"));
        };
        let rate = rate >> halved;
        let frames = blocks * 256;
        let header = Header {
            len,
            rate,
            frames,
            enhanced: true,
            dependent: kind == 1,
            substream,
            mode,
            lfe,
            bit_rate: (len as u64 * 8 * u64::from(rate) / frames as u64) as u32,
            swapped: false,
        };
        Ok(Start { header, code, halved, kind })
    }
}

/// All that a syncframe says of itself (`syncinfo` and `bsi`), as far as it
/// matters to decode it: dialogue level, compression and how to mix it down
/// are left out.
pub struct Intro {
    pub header: Header,
    pub code: usize,
    pub halved: u32,
    pub blocks: usize,
    /// The speakers of a dependent substream, if they are not those of its
    /// mode.
    pub map: Option<u16>,
    /// An independent substream that was not made out of AC-3: it has data to
    /// turn it into AC-3.
    pub convertible: bool,
}

impl Intro {
    /// Leaves `bits` where the sound starts.
    pub fn read(bits: &mut Bits) -> Result<Intro, Error> {
        if bits.peek() >> 16 != 0x0b77 {
            return Err(Error::Invalid("not AC-3"));
        }
        let start = Start::read(bits)?;
        let mut intro = Intro {
            header: start.header,
            code: start.code,
            halved: start.halved,
            blocks: start.header.frames / 256,
            map: None,
            convertible: start.header.enhanced && start.kind == 0,
        };
        if start.header.enhanced {
            intro.enhanced(bits, start.kind);
        } else {
            intro.plain(bits);
        }
        if bits.over() { Err(Error::Invalid("a syncframe cut short")) } else { Ok(intro) }
    }

    /// Programmes of one channel are two in the mode for that.
    fn programmes(&self) -> usize {
        if self.header.mode == 0 { 2 } else { 1 }
    }

    fn plain(&self, bits: &mut Bits) {
        for _ in 0..self.programmes() {
            // Dialogue level; heavy compression, language, how it was mixed.
            bits.skip(5);
            optional(bits, 8);
            optional(bits, 8);
            optional(bits, 7);
        }
        // Copyright and original.
        bits.skip(2);
        // Time codes or, with a bsid of 6, more of how to mix it down: they
        // take the same bits.
        optional(bits, 14);
        optional(bits, 14);
        additional(bits);
    }

    fn enhanced(&mut self, bits: &mut Bits, kind: u8) {
        for _ in 0..self.programmes() {
            bits.skip(5);
            optional(bits, 8);
        }
        if kind == 1 && bits.bit() {
            self.map = Some(bits.get(16) as u16);
        }
        if bits.bit() {
            self.mixing(bits, kind);
        }
        // What is in it.
        if bits.bit() {
            bits.skip(3 + 2);
            match self.header.mode {
                2 => bits.skip(4),
                6.. => bits.skip(2),
                _ => {}
            }
            for _ in 0..self.programmes() {
                optional(bits, 8);
            }
            if self.halved == 0 {
                bits.skip(1);
            }
        }
        if kind == 0 && self.blocks != 6 {
            bits.skip(1);
        }
        if kind == 2 && (self.blocks == 6 || bits.bit()) {
            bits.skip(6);
        }
        additional(bits);
    }

    /// How to mix it down or with another programme.
    fn mixing(&self, bits: &mut Bits, kind: u8) {
        let Header { mode, lfe, .. } = self.header;
        if mode > 2 {
            bits.skip(2);
        }
        if mode & 1 != 0 && mode > 2 {
            bits.skip(6);
        }
        if mode & 4 != 0 {
            bits.skip(6);
        }
        if lfe {
            optional(bits, 5);
        }
        if kind != 0 {
            return;
        }
        for _ in 0..=self.programmes() {
            optional(bits, 6);
        }
        match bits.get(2) {
            0 => {}
            1 => bits.skip(5),
            2 => bits.skip(12),
            _ => {
                let bytes = bits.get(5) as usize + 2;
                bits.seek(bits.pos() + bytes * 8);
            }
        }
        if mode < 2 {
            for _ in 0..self.programmes() {
                optional(bits, 14);
            }
        }
        if bits.bit() {
            if self.blocks == 1 {
                bits.skip(5);
            } else {
                for _ in 0..self.blocks {
                    optional(bits, 5);
                }
            }
        }
    }
}

/// A field there only if the bit before it says so.
fn optional(bits: &mut Bits, n: u32) {
    if bits.bit() {
        bits.skip(n);
    }
}

fn additional(bits: &mut Bits) {
    if bits.bit() {
        let bytes = bits.get(6) as usize + 1;
        bits.seek(bits.pos() + bytes * 8);
    }
}

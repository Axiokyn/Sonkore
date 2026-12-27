//! The format's numbers, and what is worked out from them once.

use std::sync::LazyLock;

use crate::huffman::Book;

pub mod adpcm;
pub mod huffman;
pub mod lbr;
pub mod quant;
pub mod vq;
pub mod windows;
pub mod windows_fixed;
pub mod xll;

/// The core's codebooks, ready to read with.
pub struct Books {
    /// Samples: by quantiser from the 3 levels one on, and choice within it.
    pub quant: Vec<Vec<Book>>,
    pub alloc: Vec<Book>,
    pub scale: Vec<Book>,
    pub transient: Vec<Book>,
}

pub static BOOKS: LazyLock<Books> = LazyLock::new(|| Books {
    quant: huffman::QUANT.iter().map(|q| all(q)).collect(),
    alloc: all(&huffman::ALLOC),
    scale: all(&huffman::SCALE),
    transient: all(&huffman::TRANSIENT),
});

/// The codebooks of DTS Express.
pub struct LbrBooks {
    pub tone_group: Vec<Book>,
    pub tone_scale: Book,
    pub damp: Book,
    pub phase: Book,
    pub first_amp: Book,
    pub approx: Book,
    pub amp: Book,
    pub average: Book,
    pub stereo: Book,
    pub grid_2: Book,
    pub grid_3: Book,
    pub residual: Book,
}

pub static LBR_BOOKS: LazyLock<LbrBooks> = LazyLock::new(|| LbrBooks {
    tone_group: all(&huffman::TONE_GROUP),
    tone_scale: Book::in_order(&huffman::TONE_SCALE),
    damp: Book::in_order(&huffman::DAMP),
    phase: Book::in_order(&huffman::PHASE),
    first_amp: Book::in_order(&huffman::FIRST_AMP),
    approx: Book::in_order(&huffman::APPROX),
    amp: Book::in_order(&huffman::AMP),
    average: Book::in_order(&huffman::GRID_3_AVERAGE),
    stereo: Book::in_order(&huffman::STEREO_GRID),
    grid_2: Book::in_order(&huffman::GRID_2),
    grid_3: Book::in_order(&huffman::GRID_3),
    residual: Book::in_order(&huffman::RESIDUAL),
});

fn all(books: &[&[(u8, u8)]]) -> Vec<Book> {
    books.iter().map(|codes| Book::in_order(codes)).collect()
}

/// What to take from the values read with each of the sample codebooks.
pub static QUANT_BIAS: [i32; 10] = [1, 2, 3, 4, 6, 8, 12, 16, 32, 64];
/// Bits of the choice of codebook, by quantiser. The choices past the last
/// codebook are samples not coded with any.
pub static QUANT_CHOICE_BITS: [u32; 10] = [1, 2, 2, 2, 2, 3, 3, 3, 3, 3];

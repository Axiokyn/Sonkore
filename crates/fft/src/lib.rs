//! The transforms Sonkore's sound goes through, in double precision: the
//! Fourier transform of real signals ([`RealFft`]) for the filters, the
//! equalizer and the vocoder, and the cosine transform the lossy formats
//! are made of ([`Dct4`], [`Imdct`]).
//!
//! Any length works; those made of 2, 3, 5 and 7 are the fast ones. Everything
//! is allocated when they are built: transforming never allocates.

mod butterflies;
mod complex;
mod cosine;
mod fourier;
mod lanes;
mod real;

pub use complex::Complex;
pub use cosine::{Dct4, Imdct};
pub use fourier::Fft;
pub use real::RealFft;

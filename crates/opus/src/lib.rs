//! Opus (RFC 6716, with the corrections of RFC 8251), in double precision.
//!
//! A [`Decoder`] is given the stream's header (the `OpusHead` packet of RFC
//! 7845) and then its packets, one by one; what comes out is at 48 kHz.

mod celt;
mod decoder;
mod head;
mod packet;
mod range;
mod resample;
mod silk;
mod stream;

pub use decoder::Decoder;
pub use head::Head;
pub use packet::packet_frames;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The stream is right, but this kind of it is not decoded here.
    Unsupported(&'static str),
    /// Not such a stream, or a damaged packet.
    Invalid(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Error::Unsupported(why) | Error::Invalid(why)) = self;
        f.write_str(why)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Sound of up to two channels.
type Planes = [Vec<f64>; 2];

/// Where to write it.
type Out<'a> = [&'a mut [f64]; 2];

fn after(planes: &mut Planes, at: usize) -> Out<'_> {
    planes.each_mut().map(|plane| &mut plane[at..])
}

/// The memory of a filter, or zero when it has died out: numbers near the least
/// that there can be make the processor slow, and some would never end.
fn settle(memory: f64) -> f64 {
    if memory.abs() < 1e-30 { 0.0 } else { memory }
}

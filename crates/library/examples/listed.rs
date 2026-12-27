//! What the library lists of files against what the player makes of them:
//! format, sample rate, bits, channels and length. Prints those that differ.
//!
//!     cargo run --profile fast -p sonkore-library --example listed -- FILES

use sonkore_library::metadata;

fn main() {
    let (mut same, mut other) = (0, 0);
    for file in std::env::args().skip(1) {
        let name = file.rsplit('/').next().unwrap_or(&file);
        let played = sonkore_media::Stream::open_path(file.as_ref());
        let listed = metadata::read(&sonkore_core::paths::stored_path(&file));
        let line = match (&listed, &played) {
            (None, Err(_)) => continue,
            (Some(_), Err(error)) => format!("listed, but does not play: {error}"),
            (None, Ok(stream)) => format!("plays ({:?}), but is not listed", stream.info()),
            (Some(l), Ok(stream)) => {
                let p = stream.info();
                let bits = if p.lossless || p.bits > 0 { p.bits } else { 0 };
                let length = p.frames.map(|n| n as f64 / f64::from(p.rate));
                let near = length.is_none_or(|length| (l.duration - length).abs() < 0.002);
                if (&*l.codec, l.sample_rate, l.bits, l.channels as usize)
                    == (p.codec, p.rate as _, bits as _, p.channels)
                    && near
                {
                    same += 1;
                    continue;
                }
                format!(
                    "listed {} {} Hz {} bits {} ch {:.3} s; played {} {} Hz {} bits {} ch {:.3} s",
                    l.codec,
                    l.sample_rate,
                    l.bits,
                    l.channels,
                    l.duration,
                    p.codec,
                    p.rate,
                    bits,
                    p.channels,
                    length.unwrap_or(-1.0)
                )
            }
        };
        other += 1;
        println!("{name:34.34} {line}");
    }
    println!("{same} the same, {other} not");
}

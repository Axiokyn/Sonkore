//! `decode FILE [--at FRAME] [--time]`: writes the samples to the standard
//! output as the original had them (its own width, little endian, 8 bits
//! unsigned as in a WAV; DSD, a byte of each channel in turn), to compare with other decoders; `--time` only says
//! how long it takes.

use sonkore_lossless::Stream;
use std::io::Write;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let path = std::path::PathBuf::from(args.next().ok_or("which file?")?);
    let (mut at, mut time) = (0, false);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--at" => at = args.next().ok_or("--at what?")?.parse()?,
            "--time" => time = true,
            other => return Err(format!("what is {other}?").into()),
        }
    }
    let mut stream = Stream::open_path(&path)?;
    let info = stream.info().clone();
    eprintln!("{info:?}");
    if at > 0 {
        eprintln!("at {}", stream.seek(at)?);
    }
    let start = std::time::Instant::now();
    let mut buffer = vec![0i32; 4096 * info.channels];
    let mut floats = vec![0f64; if info.float { buffer.len() } else { 0 }];
    let mut out = std::io::BufWriter::with_capacity(1 << 20, std::io::stdout().lock());
    if info.dsd {
        let mut bytes = vec![0; 4096 * info.channels];
        while let n @ 1.. = stream.read_dsd(&mut bytes)? {
            out.write_all(&bytes[..n * info.channels])?;
        }
        return Ok(out.flush()?);
    }
    let mut frames = 0;
    let width = info.bits.div_ceil(8) as usize;
    loop {
        let n = if info.float { stream.read_f64(&mut floats)? } else { stream.read_i32(&mut buffer)? };
        if n == 0 {
            break;
        }
        frames += n;
        if time {
            continue;
        }
        if info.float {
            for &s in &floats[..n * info.channels] {
                out.write_all(&(s as f32).to_le_bytes())?;
            }
        } else {
            for &s in &buffer[..n * info.channels] {
                let s = if width == 1 { s ^ i32::MIN } else { s };
                out.write_all(&s.to_le_bytes()[4 - width..])?;
            }
        }
    }
    out.flush()?;
    let took = start.elapsed().as_secs_f64();
    eprintln!(
        "{frames} frames in {took:.3} s: {:.0} times faster than playing",
        frames as f64 / f64::from(info.rate) / took
    );
    Ok(())
}

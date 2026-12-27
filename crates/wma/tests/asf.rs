//! Files written in the ways that ASF allows, and files that are damaged.

mod common;

use std::io::Cursor;

use common::container::{PLAIN, Shape, Wave, write};
use sonkore_wma::Error;
use sonkore_wma::asf::Reader;

const WAVE: Wave = Wave {
    tag: 0x161,
    channels: 2,
    rate: 44100,
    bytes_per_second: 16000,
    block_align: 240,
    bits: 16,
    extra: &[0, 0, 0, 0, 0xF, 0, 0, 0, 0, 0],
};

/// Objects of `size` bytes, or of any length if it is zero, 10 ms apart.
fn objects(count: usize, size: usize) -> Vec<(u64, Vec<u8>)> {
    let byte = |i: usize, j: usize| (i * 7 + j * 13 + (i * j) / 5) as u8;
    let length = |i: usize| if size > 0 { size } else { 1 + i * 911 % 3000 };
    (0..count).map(|i| (10 * i as u64, (0..length(i)).map(|j| byte(i, j)).collect())).collect()
}

fn read(file: &[u8]) -> Result<Vec<(u64, Vec<u8>)>, Error> {
    let mut reader = Reader::open(Cursor::new(file))?;
    let (mut all, mut data) = (Vec::new(), Vec::new());
    while let Some(time) = reader.next(&mut data)? {
        all.push((time, data.clone()));
    }
    Ok(all)
}

#[test]
fn every_way_of_writing_it() {
    let shapes = [
        ("plain", PLAIN, 0),
        ("one payload each", Shape { many: false, ..PLAIN }, 0),
        ("with another stream", Shape { other: true, ..PLAIN }, 0),
        ("without marks", Shape { marked: false, ..PLAIN }, 0),
        ("extended", Shape { extended: true, ..PLAIN }, 0),
        ("live", Shape { live: true, other: true, ..PLAIN }, 0),
        ("grouped", Shape { grouped: true, ..PLAIN }, 200),
        ("grouped, one payload each", Shape { grouped: true, many: false, ..PLAIN }, 200),
        ("spread", Shape { spread: Some((4, 240, 24)), ..PLAIN }, 960),
        ("spread, but of another size", Shape { spread: Some((4, 240, 24)), ..PLAIN }, 0),
    ];
    for (name, shape, size) in shapes {
        let objects = objects(300, size);
        let file = write(&WAVE, &objects, &shape, 3000);
        let reader = Reader::open(Cursor::new(&file)).unwrap();
        let format = reader.format();
        assert_eq!((format.tag, format.channels, format.rate), (0x161, 2, 44100), "{name}");
        assert_eq!((format.bytes_per_second, format.block_align, format.bits), (16000, 240, 16), "{name}");
        assert_eq!(format.extra, WAVE.extra, "{name}");
        assert_eq!(reader.duration(), (!shape.live).then_some(3000), "{name}");
        assert_eq!(reader.packets().is_none(), shape.live, "{name}");
        assert!(read(&file).unwrap() == objects, "{name}");
    }
}

#[test]
fn protected_and_other_files_say_why() {
    let locked = write(&WAVE, &objects(3, 0), &Shape { locked: true, ..PLAIN }, 30);
    let error = read(&locked).unwrap_err();
    assert!(matches!(error, Error::Unsupported(why) if why.contains("protected")), "{error}");
    let whole = write(&WAVE, &objects(3, 0), &PLAIN, 30);
    for length in [0, 10, 29, 60, 200] {
        assert!(matches!(read(&whole[..length]), Err(Error::Invalid(_))), "{length}");
    }
    assert!(matches!(read(&[7; 4000]), Err(Error::Invalid(_))));
}

/// A `seek` to where an object was finds it again, and all that follow.
#[test]
fn goes_anywhere() {
    let objects = objects(300, 0);
    for shape in [PLAIN, Shape { many: false, other: true, ..PLAIN }, Shape { live: true, ..PLAIN }] {
        let file = write(&WAVE, &objects, &shape, 3000);
        let mut reader = Reader::open(Cursor::new(&file)).unwrap();
        let mut data = Vec::new();
        let mut places = Vec::new();
        while reader.next(&mut data).unwrap().is_some() {
            places.push(reader.place());
        }
        for i in (0..objects.len()).rev().step_by(7) {
            reader.seek(places[i]).unwrap();
            let first = places.iter().position(|&place| place == places[i]).unwrap();
            for wanted in &objects[first..objects.len().min(i + 5)] {
                assert_eq!(reader.next(&mut data).unwrap(), Some(wanted.0));
                assert!(data == wanted.1);
            }
        }
        for ms in (0..3100).step_by(37) {
            let packet = reader.packet_at(ms).unwrap();
            reader.seek(packet).unwrap();
            let last = (ms / 10).min(299) as usize;
            assert_eq!(packet, places[last], "{ms} ms");
        }
    }
}

/// Bytes that are missing or that nobody expects take away the objects they
/// touch, and no other.
#[test]
fn goes_on_after_damage() {
    let objects = objects(300, 0);
    let file = write(&WAVE, &objects, &PLAIN, 3000);
    let first = file.len() - 56 - (file.len() - 56) / 1000 * 1000;
    let mut cut = file.clone();
    cut.drain(first + 50_300..first + 50_800);
    let mut longer = file.clone();
    longer.splice(first + 70_000..first + 70_000, [0x55; 333]);
    let mut broken = file.clone();
    // The lengths of a packet.
    broken[first + 90_003..first + 90_012].fill(0xFF);
    let short = file[..first + 100_500].to_vec();
    for (name, file) in [("cut", cut), ("longer", longer), ("broken", broken), ("short", short)] {
        let read = read(&file).unwrap();
        let wanted = if name == "short" { objects.iter().take_while(|o| read.contains(o)).count() } else { 300 };
        assert!(read.len() < 300 || name == "longer", "{name}");
        assert!(read.len() + 12 > wanted && wanted > 60, "{name}: {} of {wanted}", read.len());
        assert!(read.iter().all(|object| objects.contains(object)), "{name}");
        assert!(read.is_sorted_by_key(|object| object.0), "{name}");
    }
}

/// Whatever the bytes are, it ends, and does not give what is not there.
#[test]
fn any_bytes() {
    let mut dice = common::dice::Dice(3);
    let shapes = [
        PLAIN,
        Shape { grouped: true, live: true, ..PLAIN },
        Shape { spread: Some((2, 100, 10)), extended: true, other: true, ..PLAIN },
    ];
    for shape in &shapes {
        let file = write(&WAVE, &objects(40, 200), shape, 400);
        let mut fine = 0;
        for _ in 0..700 {
            let mut bad = file.clone();
            for _ in 0..1 + dice.roll(8) {
                // Mostly in the headers.
                let most = if dice.roll(3) == 0 { usize::MAX } else { 8 * 900 };
                dice.flip(&mut bad, most);
            }
            if dice.roll(4) == 0 {
                bad.truncate(dice.roll(bad.len()));
            }
            let Ok(mut reader) = Reader::open(Cursor::new(&bad)) else { continue };
            let (mut data, mut total) = (Vec::new(), 0);
            while let Ok(Some(_)) = reader.next(&mut data) {
                total += data.len();
            }
            assert!(total <= bad.len());
            fine += 1;
            if let Ok(packet) = reader.packet_at(dice.roll(500) as u64) {
                reader.seek(packet).unwrap();
                let _ = reader.next(&mut data);
            }
        }
        assert!(fine > 200, "{fine}");
    }
}

//! Encodes the interface and says how large it is.
use sonkore_gui_build::defs::{Reader, Unit, Words};
use sonkore_gui_build::encode::bytes;
use std::path::Path;

fn main() {
    let t = std::time::Instant::now();
    let done = sonkore_gui_build::compile(Path::new("crates/app/ui/main.ui"), Path::new("i18n"));
    let (out, _) = done.unwrap_or_else(|e| panic!("{e}"));
    println!("done in {:?}", t.elapsed());
    let u = Unit::get(&mut Reader { words: &out.words, at: 1 });
    println!(
        "{} KB; code {} KB, numbers {}, strings {}, trees {}, texts {}, languages {:?}, images {}, fonts {}",
        out.words.len() * 4 / 1024,
        u.code.len() * 4 / 1024,
        u.numbers.len(),
        u.strings.len(),
        u.trees.len(),
        u.texts.len(),
        u.languages,
        u.images.len(),
        u.fonts.len(),
    );
    let resources: Vec<Vec<u8>> = out.resources.iter().map(|r| bytes(r)).collect();
    println!("resources {} KB", resources.iter().map(|r| r.len()).sum::<usize>() / 1024);
    std::fs::write("target/ui.bin", out.words.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
    // The pictures and fonts: how many, their lengths, and then all of them.
    let mut all = (resources.len() as u32).to_le_bytes().to_vec();
    resources.iter().for_each(|r| all.extend((r.len() as u32).to_le_bytes()));
    resources.iter().for_each(|r| all.extend(&r[..]));
    std::fs::write("target/ui.res", all).unwrap();
}

//! What the examples share: the interface `sonkore-gui-build`'s example wrote.

/// Loads target/ui.bin and target/ui.res.
pub fn load() {
    let read = |p: &str| -> &'static [u8] {
        std::fs::read(p).expect("cargo run -p sonkore-gui-build --example encode").leak()
    };
    let (bytes, all) = (read("target/ui.bin"), read("target/ui.res"));
    let number = |i: usize| u32::from_le_bytes(all[i * 4..i * 4 + 4].try_into().unwrap()) as usize;
    let mut at = (number(0) + 1) * 4;
    let resources: Vec<&'static [u8]> = (0..number(0))
        .map(|i| {
            let r = &all[at..at + number(i + 1)];
            at += r.len();
            r
        })
        .collect();
    sonkore_gui::unit::load(bytes, resources.leak());
}

//! Compiles the interface (crates/app/ui), with the translations
//! (i18n/<lang>.po, gettext) bundled in the binary.

fn main() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    axiokyn_gui_build::build(&axiokyn_gui_build::Sources {
        main: root.join("crates/app/ui/main.ui"),
        i18n: vec![root.join("i18n")],
        ..Default::default()
    });
}

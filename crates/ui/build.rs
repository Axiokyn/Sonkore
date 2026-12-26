//! Compiles the interface (crates/app/ui), with the translations
//! (i18n/<lang>.po, gettext) bundled in the binary.

fn main() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    sonkore_gui_build::build(&root.join("crates/app/ui/main.ui"), &root.join("i18n"));
}

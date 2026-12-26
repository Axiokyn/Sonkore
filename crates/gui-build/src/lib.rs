// SPDX-License-Identifier: GPL-3.0-or-later
//! Builds the interface of sonkore-gui from the design files.
//!
//! They are read (`lex`, `parse`), their components unfolded (`design`,
//! `expand`), every name found (`resolve`), sizes and places worked out
//! (`lower`), what is of no use taken away (`simplify`) and the rest written
//! down (`encode`, `api`).

pub mod api;
#[path = "../../gui/src/defs.rs"]
#[allow(dead_code)]
pub mod defs;
pub mod design;
pub mod encode;
mod expand;
mod ir;
mod lex;
mod lower;
mod parse;
mod po;
mod resolve;
pub mod simplify;
mod types;

use encode::{Encoded, Encoder};
use std::path::{Path, PathBuf};

/// The interface of a design, and the files it is made of. `i18n`: the folder
/// of the `.po` files.
pub fn compile(main: &Path, i18n: &Path) -> Result<(Encoded, Vec<PathBuf>), String> {
    let mut read = Vec::new();
    let mut compile = || -> lex::Result<Encoded> {
        let mut d = design::load(main)?;
        let (texts, files) = po::Texts::load(i18n)?;
        d.texts = texts;
        d.resolve()?;
        d.lower()?;
        let plan = d.simplify();
        read = files;
        read.append(&mut d.read);
        Ok(Encoder::new(&d, &plan).encode())
    };
    let done = compile().map_err(|e| e.to_string())?;
    Ok((done, read))
}

/// For a build script: reads the design and leaves in OUT_DIR `ui.rs`, the
/// code to include, and what it needs.
pub fn build(main: &Path, i18n: &Path) {
    let out = std::env::var("OUT_DIR").expect("run by cargo");
    let out = Path::new(&out);
    println!("cargo:rerun-if-changed={}", i18n.display());
    let (done, read) = compile(main, i18n).unwrap_or_else(|e| panic!("{e}"));
    for f in read {
        println!("cargo:rerun-if-changed={}", f.display());
    }
    let write = |name: &str, bytes: &[u8]| std::fs::write(out.join(name), bytes).expect(name);
    write("ui.bin", &done.words.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>());
    let mut code = String::from("use sonkore_gui as gui;\n");
    code += "gui::interface!(\"ui.bin\", [";
    for (i, r) in done.resources.iter().enumerate() {
        write(&format!("r{i}"), &encode::bytes(r));
        code += &format!("\"r{i}\", ");
    }
    code += "]);\n";
    code += &done.api;
    write("ui.rs", code.as_bytes());
}

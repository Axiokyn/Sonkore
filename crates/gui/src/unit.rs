//! The interface file, and the language its texts are in.

use crate::defs::{Reader, TreeDef, Unit, Words};
use crate::graph;
use crate::image::Image;
use crate::value::{SharedText, Value};
use std::cell::{Cell, RefCell};

/// The numbers, strings and code, in the shape they are used in.
pub struct Loaded {
    pub numbers: Vec<f64>,
    pub strings: Vec<SharedText>,
    pub rooms: Vec<u32>,
    pub code: Vec<u32>,
    pub unit: Unit,
    words: Vec<u32>,
    trees: usize,
    resources: &'static [&'static [u8]],
}

thread_local! {
    static UNIT: Cell<Option<&'static Loaded>> = const { Cell::new(None) };
    static TREES: RefCell<Vec<Option<&'static TreeDef>>> = const { RefCell::new(Vec::new()) };
    static IMAGES: RefCell<Vec<Option<Image>>> = const { RefCell::new(Vec::new()) };
    static LANGUAGE: Cell<usize> = const { Cell::new(0) };
}

/// Gives the program its interface. It stays until the end.
pub fn load(bytes: &'static [u8], resources: &'static [&'static [u8]]) {
    if UNIT.with(Cell::get).is_some() {
        return;
    }
    let words: Vec<u32> = bytes.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    let mut r = Reader { words: &words, at: 1 };
    let mut unit = Unit::get(&mut r);
    let take = std::mem::take::<Vec<u32>>;
    let l = Loaded {
        numbers: std::mem::take(&mut unit.numbers),
        strings: std::mem::take(&mut unit.strings).into_iter().map(Into::into).collect(),
        rooms: take(&mut unit.rooms),
        code: take(&mut unit.code),
        trees: words[0] as usize,
        unit,
        words,
        resources,
    };
    TREES.with(|t| t.borrow_mut().resize(l.unit.trees.len(), None));
    IMAGES.with(|t| t.borrow_mut().resize(l.unit.images.len(), None));
    UNIT.with(|u| u.set(Some(Box::leak(Box::new(l)))));
}

pub fn unit() -> &'static Loaded {
    UNIT.with(Cell::get).expect("the interface is not loaded")
}

/// A tree, read the first time it is needed.
pub fn tree(i: u32) -> &'static TreeDef {
    if let Some(t) = TREES.with(|t| t.borrow()[i as usize]) {
        return t;
    }
    let u = unit();
    let mut r = Reader { words: &u.words, at: u.trees + u.unit.trees[i as usize] as usize };
    let t: &'static TreeDef = Box::leak(Box::new(TreeDef::get(&mut r)));
    TREES.with(|all| all.borrow_mut()[i as usize] = Some(t));
    t
}

pub fn resource(i: u32) -> &'static [u8] {
    unit().resources[i as usize]
}

/// A picture of the design.
pub fn image(i: usize) -> Image {
    if let Some(x) = IMAGES.with(|t| t.borrow()[i].clone()) {
        return x;
    }
    let (kind, resource_at) = &unit().unit.images[i];
    let x = Image::from_resource(resource(*resource_at), kind);
    IMAGES.with(|t| t.borrow_mut()[i] = Some(x.clone()));
    x
}

/// The number of the language in use; who asks depends on it.
fn language() -> usize {
    graph::depend(graph::LANGUAGE);
    LANGUAGE.with(Cell::get)
}

/// What separates the decimals in the language in use.
pub fn separator() -> char {
    match unit().unit.languages.get(language()) {
        Some((_, c)) => char::from_u32(*c).unwrap_or('.'),
        None => '.',
    }
}

/// The text `i` in the language in use, or in the original one.
fn pick<T>(all: &[Option<T>]) -> Option<&T> {
    all.get(language()).and_then(Option::as_ref).or_else(|| all.first()?.as_ref())
}

pub fn text(i: usize, args: &[Value]) -> SharedText {
    pick(&unit().unit.texts[i]).map_or_else(SharedText::new, |s| crate::eval::fill(s, args))
}

/// Puts the texts in a language; "" is the original one.
pub fn select_language(name: &str) -> bool {
    let found = match name {
        "" => Some(0),
        n => unit().unit.languages.iter().position(|l| l.0 == n),
    };
    let Some(i) = found else { return false };
    if LANGUAGE.with(|c| c.replace(i)) != i {
        graph::mark(graph::LANGUAGE);
    }
    true
}

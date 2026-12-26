// SPDX-License-Identifier: GPL-3.0-or-later
//! Expressions once every name in them is known: they speak of properties,
//! elements and functions by number, of any tree of the interface.

use crate::types::{Enum, Name, Type};

pub type Id = u32;

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Void,
    Num(f64),
    Str(Name),
    Bool(bool),
    /// 0xAARRGGBB
    Color(u32),
    Enum(&'static Enum, u32),
    Prop(Id),
    Arg(u32, Type),
    /// Locals have a number of their own in the whole interface.
    Local(Id, Type),
    Let(Id, Box<Expr>),
    Field(Box<Expr>, u32, Type),
    Index(Box<Expr>, Box<Expr>, Type),
    Cast(Box<Expr>, Type),
    Block(Vec<Expr>),
    /// One of `defs::func`.
    Func(u32, Vec<Expr>, Type),
    /// One that asks something of an element.
    Item(u32, Id, Vec<Expr>, Type),
    Callback(Id, Vec<Expr>),
    Call(Id, Vec<Expr>),
    Set(Id, Box<Expr>),
    /// `L` and `G` are `<=` and `>=`, `=` is `==`, `!` is `!=`.
    Binary(char, Box<Expr>, Box<Expr>, Type),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    /// The number of the picture; 0 for none.
    Image(u32),
    If(Box<[Expr; 3]>),
    Array(Type, Vec<Expr>),
    Struct(Type, Vec<Expr>),
    Linear(Box<Expr>, Vec<(Expr, Expr)>),
    /// Centre and radius.
    Radial(Box<[Expr; 3]>, Vec<(Expr, Expr)>),
    /// Whether it is the maximum.
    MinMax(bool, Type, Box<[Expr; 2]>),
    /// A text to translate and its values.
    Text(u32, Vec<Expr>),
    /// Pieces of `defs::path`.
    Path(Vec<(u32, Vec<Expr>)>),
    /// Opens a popup.
    Show(Id),
    Close(Id),
    /// In the order of `types::ROOM`.
    Room(Box<[Expr; 4]>),
    /// Alignment, spacing, begin, end.
    RoomAlong(Box<[Expr; 4]>, Cells),
    /// Begin and end.
    RoomAcross(Box<[Expr; 2]>, Cells),
    /// Alignment, size, spacing, begin, end.
    Share(Box<[Expr; 5]>, Cells),
    /// As Share, then begin and end of the other way, and the cells there
    /// for the width a local has.
    RoomMeasured(Box<[Expr; 5]>, Cells, Box<[Expr; 2]>, Id, Vec<Cell>),
    /// An entry of a layout.
    Placed(Id, u32),
    /// An entry of a repeated cell: entry, entries of each, index.
    PlacedRow(Id, u32, Box<Expr>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Static(Expr),
    /// As many as a repeater has.
    Forever(Id),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cells {
    pub vertical: bool,
    /// The size the other way, for what is as tall as its width asks.
    pub across: Option<Box<Expr>>,
    pub list: Vec<Cell>,
}

pub fn num(n: impl Into<f64>) -> Expr {
    Expr::Num(n.into())
}

pub fn binary(op: char, a: Expr, b: Expr, ty: Type) -> Expr {
    Expr::Binary(op, Box::new(a), Box::new(b), ty)
}

pub fn max(a: Expr, b: Expr) -> Expr {
    Expr::MinMax(true, Type::Length, Box::new([a, b]))
}

pub fn min(a: Expr, b: Expr) -> Expr {
    Expr::MinMax(false, Type::Length, Box::new([a, b]))
}

pub fn choice(c: Expr, a: Expr, b: Expr) -> Expr {
    Expr::If(Box::new([c, a, b]))
}

macro_rules! visitor {
    ($visit:ident, $cells:ident, $list:ident $(, $m:tt)?) => {
        /// Every expression right inside this one.
        pub fn $visit(&$($m)? self, f: &mut dyn FnMut(&$($m)? Expr)) {
            use Expr::*;
            match self {
                Void | Num(_) | Str(_) | Bool(_) | Color(_) | Enum(..) | Prop(_) | Arg(..) | Local(..) | Image(_)
                | Show(_) | Close(_) | Placed(..) => {}
                Let(_, e) | Field(e, ..) | Cast(e, _) | Set(_, e) | Not(e) | Neg(e) | PlacedRow(_, _, e) => f(e),
                Index(a, b, _) | Binary(_, a, b, _) => {
                    f(a);
                    f(b);
                }
                Block(v) | Func(_, v, _) | Item(_, _, v, _) | Callback(_, v) | Call(_, v) | Array(_, v) | Struct(_, v)
                | Text(_, v) => v.$list().for_each(f),
                If(v) => v.$list().for_each(f),
                Linear(a, stops) => {
                    f(a);
                    for (c, at) in stops {
                        f(c);
                        f(at);
                    }
                }
                Radial(p, stops) => {
                    p.$list().for_each(&mut *f);
                    for (c, at) in stops {
                        f(c);
                        f(at);
                    }
                }
                MinMax(_, _, v) => v.$list().for_each(f),
                Path(v) => v.$list().for_each(|p| p.1.$list().for_each(&mut *f)),
                Room(v) => v.$list().for_each(f),
                RoomAlong(v, c) => {
                    v.$list().for_each(&mut *f);
                    c.$cells(f);
                }
                RoomAcross(v, c) => {
                    v.$list().for_each(&mut *f);
                    c.$cells(f);
                }
                Share(v, c) => {
                    v.$list().for_each(&mut *f);
                    c.$cells(f);
                }
                RoomMeasured(v, c, p, _, m) => {
                    v.$list().for_each(&mut *f);
                    c.$cells(f);
                    p.$list().for_each(&mut *f);
                    m.$list().for_each(|c| {
                        if let Cell::Static(e) = c {
                            f(e)
                        }
                    });
                }
            }
        }
    };
}

macro_rules! cells {
    ($name:ident, $list:ident $(, $m:tt)?) => {
        fn $name(&$($m)? self, f: &mut dyn FnMut(&$($m)? Expr)) {
            if let Some(e) = &$($m)? self.across {
                f(e);
            }
            for c in &$($m)? self.list {
                if let Cell::Static(e) = c {
                    f(e);
                }
            }
        }
    };
}

impl Cells {
    cells!(visit, iter);
    cells!(visit_mut, iter_mut, mut);
}

impl Expr {
    visitor!(visit, visit, iter);
    visitor!(visit_mut, visit_mut, iter_mut, mut);

    /// This one and every one inside it, from the outside in.
    pub fn walk(&self, f: &mut dyn FnMut(&Expr)) {
        f(self);
        self.visit(&mut |e| e.walk(f));
    }

    /// From the inside out.
    pub fn walk_mut(&mut self, f: &mut dyn FnMut(&mut Expr)) {
        self.visit_mut(&mut |e| e.walk_mut(f));
        f(self);
    }

    pub fn any(&self, f: &dyn Fn(&Expr) -> bool) -> bool {
        let mut yes = false;
        self.walk(&mut |e| yes |= f(e));
        yes
    }

    pub fn is_zero(&self) -> bool {
        *self == Expr::Num(0.0)
    }
}

//! What each class of element knows: the size it would like, and how it looks.

use crate::defs::{NONE, item};
use crate::graph;
use crate::paint::{Boxed, Curve, Frame, Look, Picture};
use crate::path::Fit;
use crate::text::{self, Inks, Marks, Side, Space, Style, Text, Wrap};
use crate::tree::Tree;
use crate::value::{Room, SharedText, Value};
use std::rc::Rc;

/// What an element remembers.
#[derive(Default)]
pub enum State {
    #[default]
    None,
    Text(Box<Text>),
    /// A text being written, and what the keyboard did to it.
    Field(Box<crate::field::Field>),
    Mover(Box<crate::scroll::Mover>),
}

fn growing() -> Room {
    Room { grow: 1.0, ..Room::ANY }
}

fn asks(least: f32, wanted: f32) -> Room {
    Room { least, wanted, ..Room::ANY }
}

fn fit(n: f32) -> Fit {
    match n as u32 {
        1 => Fit::Contain,
        2 => Fit::Cover,
        3 => Fit::Preserve,
        _ => Fit::Fill,
    }
}

fn side(n: f32) -> Side {
    match n as u32 {
        2 => Side::Start,
        1 | 4 => Side::End,
        3 => Side::Center,
        _ => Side::Start,
    }
}
fn side_down(n: f32) -> Side {
    match n as u32 {
        1 => Side::Center,
        2 => Side::End,
        _ => Side::Start,
    }
}

/// The numbers of the properties that say how a text looks.
struct Font {
    family: u32,
    size: u32,
    weight: u32,
    line: u32,
}
const TEXT: Font = Font {
    family: item::text::FONT_FAMILY,
    size: item::text::FONT_SIZE,
    weight: item::text::FONT_WEIGHT,
    line: item::text::LINE_HEIGHT,
};
const INPUT: Font = Font {
    family: item::input::FONT_FAMILY,
    size: item::input::FONT_SIZE,
    weight: item::input::FONT_WEIGHT,
    line: item::input::LINE_HEIGHT,
};

impl Tree {
    pub fn string(&self, node: u32, k: u32) -> SharedText {
        self.prop(node, k).map(|n| graph::read(n, Value::str)).unwrap_or_default()
    }

    fn scale(&self) -> f32 {
        self.window().map_or(1.0, |w| w.scale())
    }

    /// The first tree of the window or popup it is in.
    pub fn top(self: &Rc<Self>) -> Rc<Tree> {
        let mut t = self.clone();
        while t.rep != NONE {
            let Some(up) = t.ups.first().and_then(|u| u.tree.upgrade()) else { break };
            t = up;
        }
        t
    }

    pub fn style(self: &Rc<Self>, node: u32) -> Style {
        let f = if self.node(node).class == item::FIELD { &INPUT } else { &TEXT };
        let mut s = Style {
            family: self.string(node, f.family),
            weight: self.num(node, f.weight) as i32,
            size: self.num(node, f.size),
            spacing: if self.node(node).class == item::FIELD {
                0.0
            } else {
                self.num(node, item::text::LETTER_SPACING)
            },
            line: self
                .prop(node, f.line)
                .map(|n| graph::num(n) as f32)
                .filter(|v| v.is_finite() && *v >= 0.0 && *v != 1.0),
        };
        if s.family.is_empty() || s.weight == 0 || s.size == 0.0 {
            // What it does not say, its window does; a popup's window, the one it is in.
            let top = self.top();
            let window = self.window().and_then(|w| w.tree.borrow().clone());
            for t in std::iter::once(top).chain(window) {
                if t.def.nodes.first().is_none_or(|n| n.class != item::WINDOW) {
                    continue;
                }
                if s.family.is_empty() {
                    s.family = t.string(0, item::window::FONT_FAMILY);
                }
                if s.weight == 0 {
                    s.weight = t.num(0, item::window::FONT_WEIGHT) as i32;
                }
                if s.size == 0.0 {
                    s.size = t.num(0, item::window::FONT_SIZE);
                }
            }
        }
        if s.size == 0.0 {
            s.size = text::DEFAULT_SIZE;
        }
        s
    }

    fn wrap(&self, node: u32) -> Wrap {
        if self.node(node).class == item::FIELD {
            return Wrap::No;
        }
        match self.num(node, item::text::WRAP) as u32 {
            1 => Wrap::Word,
            2 => Wrap::Char,
            _ => Wrap::No,
        }
    }

    /// Calls `f` with the text of an element, its letters already chosen.
    pub fn with_text<R>(self: &Rc<Self>, node: u32, f: impl FnOnce(&mut Text) -> R) -> R {
        let (style, wrap, scale) = (self.style(node), self.wrap(node), self.scale());
        let input = self.node(node).class == item::FIELD;
        let text = if input { crate::field::seen(self, node) } else { self.string(node, item::text::TEXT) };
        let mut s = self.states[node as usize].borrow_mut();
        match &mut *s {
            State::Text(t) if t.is(&text, &style, wrap, scale) => f(t),
            State::Field(x) => {
                let old = x.shaped.take().filter(|t| t.is(&text, &style, wrap, scale));
                let mut t = old.unwrap_or_else(|| Box::new(Text::new(text, style, wrap, scale)));
                let r = f(&mut t);
                x.shaped = Some(t);
                r
            }
            s => {
                let mut t = Box::new(Text::new(text, style, wrap, scale));
                let r = f(&mut t);
                *s = State::Text(t);
                r
            }
        }
    }

    /// The place a text that is written has.
    pub fn space(&self, node: u32) -> Space {
        let g = self.geometry(node);
        Space {
            width: g[2],
            height: g[3],
            across: side(self.num(node, item::input::HALIGN)),
            down: side_down(self.num(node, item::input::VALIGN)),
            elide: false,
        }
    }

    /// The size it would like. `across`: the width there is, for the
    /// vertical one; less than 0 if nobody knows.
    pub fn own_room(self: &Rc<Self>, node: u32, vertical: bool, across: f32) -> Room {
        match self.node(node).class {
            item::WINDOW => Room::ANY,
            item::IMAGE => {
                let own = match self.prop(node, item::image::SOURCE) {
                    Some(n) => graph::read(n, |v| v.image().dims()).map(|v| v as f32),
                    None => [0.0; 2],
                };
                let wanted = match vertical {
                    _ if own[0] == 0.0 || own[1] == 0.0 => 0.0,
                    false => own[0],
                    true => {
                        let w = if across >= 0.0 { across } else { self.num(node, item::image::WIDTH) };
                        own[1] * w / own[0]
                    }
                };
                Room { wanted, ..Room::ANY }
            }
            item::TEXT | item::FIELD => self.text_size(node, vertical, across),
            _ => growing(),
        }
    }

    fn text_size(self: &Rc<Self>, node: u32, vertical: bool, across: f32) -> Room {
        let input = self.node(node).class == item::FIELD;
        let wrap = self.wrap(node);
        if vertical {
            let height = if wrap == Wrap::No {
                let text = self.string(node, item::text::TEXT);
                let line = if text.contains('\n') { None } else { text::line_height(&self.style(node)) };
                line.unwrap_or_else(|| self.with_text(node, |t| t.size(None)[1]))
            } else {
                let w = if across >= 0.0 { across } else { self.num(node, item::text::WIDTH) };
                self.with_text(node, |t| t.size(Some(w))[1])
            };
            return asks(height.ceil(), height.ceil());
        }
        let elide = !input && self.num(node, item::text::OVERFLOW) as u32 == 1;
        if wrap == Wrap::Word && !elide {
            let [min, wide] = self.with_text(node, |t| t.widths());
            return asks(min.ceil(), wide.ceil());
        }
        let wide = self.with_text(node, |t| t.size(None)[0]);
        let min = match wrap {
            _ if elide => wide.min(text::letter_size(&self.style(node), '…')[0]),
            Wrap::No => wide,
            _ => 0.0,
        };
        asks(min.ceil(), wide.ceil())
    }

    pub fn font_metrics(self: &Rc<Self>, node: u32) -> [f32; 4] {
        text::metrics(&self.style(node))
    }

    fn radii(&self, node: u32, first: u32) -> [f32; 4] {
        std::array::from_fn(|i| self.num(node, first + i as u32))
    }

    /// How an element looks now; who asks depends on everything it needs.
    pub fn look(self: &Rc<Self>, node: u32, size: [f32; 2]) -> Look {
        use item::*;
        let brush = |k: u32| self.value(node, k).brush();
        let color = |k: u32| self.value(node, k).brush().color();
        match self.node(node).class {
            RECTANGLE => {
                let b = brush(rect::BACKGROUND);
                if b.is_transparent() { Look::None } else { Look::Fill(b) }
            }
            class @ (BASIC | BORDER) => {
                let radius = if class == BASIC {
                    [self.num(node, rect::BORDER_RADIUS); 4]
                } else {
                    self.radii(node, rect::TOP_LEFT)
                };
                let frame = Frame { border: self.num(node, rect::BORDER_WIDTH), radius };
                let (fill, line) = (brush(rect::BACKGROUND), color(rect::BORDER_COLOR));
                if fill.is_transparent() && (line.alpha() == 0 || frame.border <= 0.0) {
                    return Look::None;
                }
                Look::Box(Rc::new(Boxed { fill, line, frame }))
            }
            CLIP => {
                if !self.flag(node, clip::CLIP) {
                    return Look::None;
                }
                let radius = self.radii(node, clip::TOP_LEFT).map(|r| r.max(0.0));
                let f = Frame { border: self.num(node, clip::BORDER_WIDTH), radius };
                Look::Clip((f != Frame::default()).then(|| Rc::new(f)))
            }
            MOVER => Look::Clip(None),
            OPACITY => Look::Fade(self.num(node, 0)),
            item::TEXT => {
                let space = Space {
                    width: size[0],
                    height: size[1],
                    across: side(self.num(node, text::HALIGN)),
                    down: side_down(self.num(node, text::VALIGN)),
                    elide: self.num(node, text::OVERFLOW) as u32 == 1,
                };
                let inks = Inks { text: color(text::COLOR), ..Default::default() };
                let placed = self.with_text(node, |t| t.place(&space, &Marks::default()));
                Look::Text(placed, Rc::new(inks))
            }
            FIELD => {
                let space = self.space(node);
                let inks = Inks {
                    text: color(input::COLOR),
                    selected: color(input::SEL_FOREGROUND),
                    behind_selected: color(input::SEL_BACKGROUND),
                };
                let marks = crate::field::marks(self, node);
                let placed = self.with_text(node, |t| t.place(&space, &marks));
                Look::Text(placed, Rc::new(inks))
            }
            IMAGE => {
                let image = self.value(node, image::SOURCE).image();
                if image.dims().contains(&0) {
                    return Look::None;
                }
                let tint = color(image::RECOLOR);
                Look::Picture(Rc::new(Picture { image, tint, fit: fit(self.num(node, image::FIT)) }))
            }
            PATH => {
                let Value::Path(outline) = self.value(node, path::ELEMENTS) else { return Look::None };
                if outline.is_empty() {
                    return Look::None;
                }
                Look::Curve(Rc::new(Curve {
                    outline,
                    fit: fit(self.num(node, path::FIT)),
                    view: std::array::from_fn(|i| self.num(node, path::VX + i as u32)),
                    fill: brush(path::FILL),
                    stroke: brush(path::STROKE),
                    width: self.num(node, path::STROKE_WIDTH),
                    cap: self.num(node, path::CAP) as u32,
                    join: self.num(node, path::JOIN) as u32,
                    miter: self.num(node, path::MITER),
                }))
            }
            WINDOW => {
                // A popup has nothing behind.
                let first =
                    self.window().is_some_and(|w| w.tree.borrow().as_ref().is_some_and(|t| Rc::ptr_eq(t, self)));
                if first { Look::Back(brush(window::BACKGROUND)) } else { Look::None }
            }
            _ => Look::None,
        }
    }
}

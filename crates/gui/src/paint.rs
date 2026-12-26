//! Painting a window. First every element that changed says how it looks now
//! and where it is, and that gives the areas to paint again; then those areas
//! are painted, from the back to the front.
//!
//! Places are in units until the last moment. Then each side of an element
//! goes to the nearest pixel on its own: two that touch still do.

use crate::defs::{NONE, REPEATER, item};
use crate::draw::{self, Area, Canvas, Paint, Rect, Region, Rounded, Shape, Stencil, Texture, round};
use crate::graph;
use crate::image::Image;
use crate::path::{self, Fit, Outline};
use crate::text::{Inks, Placed};
use crate::tree::Tree;
use crate::value::{Brush, Color};
use std::cell::RefCell;
use std::rc::Rc;

/// How an element looks, with everything it needs to be painted.
#[derive(Clone, PartialEq, Default)]
pub enum Look {
    #[default]
    None,
    /// What is behind everything in a window.
    Back(Brush),
    Fill(Brush),
    Box(Rc<Boxed>),
    Text(Rc<Placed>, Rc<Inks>),
    Picture(Rc<Picture>),
    Curve(Rc<Curve>),
    /// Its children are not seen outside; the border and the corners, if any.
    Clip(Option<Rc<Frame>>),
    Fade(f32),
}

/// The width of a border and the radius of each corner: top left, top right,
/// bottom right, bottom left.
#[derive(Clone, Copy, PartialEq, Default)]
pub struct Frame {
    pub border: f32,
    pub radius: [f32; 4],
}

#[derive(PartialEq)]
pub struct Boxed {
    pub fill: Brush,
    pub line: Color,
    pub frame: Frame,
}

#[derive(PartialEq)]
pub struct Picture {
    pub image: Image,
    pub tint: Color,
    pub fit: Fit,
}

#[derive(PartialEq)]
pub struct Curve {
    pub outline: Outline,
    pub fit: Fit,
    pub view: [f32; 4],
    pub fill: Brush,
    pub stroke: Brush,
    pub width: f32,
    pub cap: u32,
    pub join: u32,
    pub miter: f32,
}

/// Where an element was the last time.
#[derive(Default)]
pub struct Place {
    /// In the one around it.
    geometry: [f32; 4],
    /// In the window.
    at: [f32; 2],
    /// The pixels it was painted on; for what only holds others, the ones
    /// they can be on.
    drawn: Rect,
    flags: u8,
    look: Look,
}

impl Place {
    /// None of it was painted.
    pub fn is_hidden(&self) -> bool {
        self.drawn.is_empty()
    }
}

/// Its geometry is still the same.
const PLACED: u8 = 1;
/// Its look too.
const LOOKED: u8 = 2;
/// Something inside changed.
const BELOW: u8 = 4;
/// Its children have been painted.
const OPEN: u8 = 8;

pub type Places = Box<[RefCell<Place>]>;

/// What two areas (x, y, width, height) share.
fn shared(a: [f32; 4], b: [f32; 4]) -> Option<[f32; 4]> {
    let (x0, y0) = (a[0].max(b[0]), a[1].max(b[1]));
    let (x1, y1) = ((a[0] + a[2]).min(b[0] + b[2]), (a[1] + a[3]).min(b[1] + b[3]));
    (x1 > x0 && y1 > y0).then(|| [x0, y0, x1 - x0, y1 - y0])
}

/// An area of an element that is at `at`, in pixels.
fn pixels([x, y, w, h]: [f32; 4], at: [f32; 2], scale: f32) -> Area {
    Area::new((x + at[0]) * scale, (y + at[1]) * scale, w * scale, h * scale)
}

/// A border has whole pixels, and at least one.
fn border(width: f32, scale: f32) -> i32 {
    if width > 0.0 { round(width * scale).max(1.0) as i32 } else { 0 }
}

impl Frame {
    /// The shape of an element, in pixels, and how wide its border is. When
    /// its corners do not fit, all of them shrink the same, as in CSS.
    fn shape(&self, area: Rect, scale: f32) -> (Shape, i32) {
        let [tl, tr, br, bl] = self.radius.map(|r| r.max(0.0) * scale);
        let (w, h) = (area.width() as f32, area.height() as f32);
        let by = [(w, tl + tr), (w, bl + br), (h, tl + bl), (h, tr + br)]
            .iter()
            .filter(|(side, both)| both > side)
            .fold(1.0, |by: f32, (side, both)| by.min(side / both));
        (Shape { area, radius: [tl, tr, br, bl].map(|r| r * by) }, border(self.border, scale))
    }
}

/// What is around an element: where its own space starts, the part of it that
/// is seen, how much of its colour is left and how many rounded clips it is in.
#[derive(Clone, Copy)]
struct Around {
    at: [f32; 2],
    clip: [f32; 4],
    alpha: f32,
    rounds: usize,
}

impl Around {
    fn new(size: [i32; 2], scale: f32, at: [f32; 2]) -> Self {
        let clip = [0.0, 0.0, size[0] as f32 / scale, size[1] as f32 / scale];
        Self { at: [0.0; 2], clip, alpha: 1.0, rounds: 0 }.moved(at)
    }

    fn moved(mut self, by: [f32; 2]) -> Self {
        self.at = [self.at[0] + by[0], self.at[1] + by[1]];
        self.clip = [self.clip[0] - by[0], self.clip[1] - by[1], self.clip[2], self.clip[3]];
        self
    }

    /// The pixels something here can be painted on.
    fn visible(&self, rounds: &[Shape], scale: f32) -> Option<Rect> {
        let r = pixels(self.clip, self.at, scale).round();
        let r = rounds.iter().try_fold(r, |r, c| r.and(&c.area))?;
        (!r.is_empty()).then_some(r)
    }

    /// For the children of something that cuts them: `false` if none is seen.
    fn cut(&mut self, size: [f32; 2], frame: Option<&Frame>, rounds: &mut Vec<Shape>, scale: f32) -> bool {
        let whole = [0.0, 0.0, size[0], size[1]];
        let Some(frame) = frame else {
            return shared(self.clip, whole).map(|c| self.clip = c).is_some();
        };
        // The border is painted by someone else: what is cut starts after it.
        let (shape, line) = frame.shape(pixels(whole, self.at, scale).round(), scale);
        let b = line as f32 / scale;
        let Some(clip) = shared(self.clip, [b, b, size[0] - b * 2.0, size[1] - b * 2.0]) else { return false };
        self.clip = clip;
        let inside = shape.inside(line);
        if inside.area.is_empty() {
            return false;
        }
        if inside.is_round() {
            rounds.push(inside);
            self.rounds = rounds.len();
        }
        true
    }

    fn is_seen(&self, [w, h]: [f32; 2]) -> bool {
        w > 0.0 && h > 0.0 && shared(self.clip, [0.0, 0.0, w, h]).is_some()
    }
}

/// Some paintings have to be looked at again.
pub fn mark_dirty() {
    for e in graph::take_paints() {
        if !graph::due(e) {
            continue;
        }
        let Some(t) = graph::owner(e.0) else { continue };
        let node = t.element(e.0);
        t.places[node as usize].borrow_mut().flags &= !(PLACED | LOOKED);
        mark_around(t, node);
    }
}

fn mark_around(mut t: Rc<Tree>, mut node: u32) {
    loop {
        node = match t.node(node).parent {
            NONE => {
                let Some((above, rep)) = t.above() else { return };
                t = above;
                rep
            }
            p => p,
        };
        let mut p = t.places[node as usize].borrow_mut();
        if p.flags & BELOW != 0 {
            return;
        }
        p.flags |= BELOW;
    }
}

/// Finds out what changed since the last time.
pub struct Update<'a> {
    pub size: [i32; 2],
    pub scale: f32,
    /// Where what changed is added.
    pub region: &'a mut Region,
    rounds: Vec<Shape>,
}

/// Why an element is looked at.
#[derive(Clone, Copy)]
struct Why {
    /// What is around it is not the same.
    moved: bool,
    /// What it is painted through is not the same.
    repaint: bool,
}

impl<'a> Update<'a> {
    pub fn new(size: [i32; 2], scale: f32, region: &'a mut Region) -> Self {
        Self { size, scale, region, rounds: Vec::new() }
    }

    /// A window or a popup, at a place. `all`: the size, the scale or the
    /// place are not the same as the last time.
    pub fn tree(&mut self, t: &Rc<Tree>, at: [f32; 2], all: bool) {
        self.rounds.clear();
        if all || needed(t, 0) {
            self.element(t, 0, Around::new(self.size, self.scale, at), Why { moved: all, repaint: false });
        }
    }

    fn element(&mut self, t: &Rc<Tree>, node: u32, around: Around, why: Why) {
        let def = t.node(node);
        let paint = t.paint_node(node);
        let place = &t.places[node as usize];
        let flags = place.borrow().flags;
        if def.class == REPEATER {
            if flags & PLACED == 0 {
                graph::observe(paint, || graph::depend(t.base + t.def.reps[def.geom as usize].gen_slot));
            }
            let mut p = place.borrow_mut();
            p.flags = p.flags & !BELOW | PLACED;
            drop(p);
            t.each_row(def.geom, |row| {
                if why.moved || why.repaint || needed(row, 0) {
                    self.element(row, 0, around, why);
                }
            });
            return;
        }

        let old = {
            let p = place.borrow();
            (p.geometry, p.at, p.drawn)
        };
        let g = match flags & PLACED {
            0 => graph::observe(paint, || t.geometry(node)),
            _ => old.0,
        };
        let size = [g[2], g[3]];
        let mut inner = around.moved([g[0], g[1]]);
        let holds = matches!(def.class, item::CLIP | item::MOVER | item::OPACITY | item::TRANSFORM);
        let visible = inner.visible(&self.rounds[..inner.rounds], self.scale);
        let seen = visible.is_some() && inner.is_seen(size);
        let mut look_changed = false;
        if flags & LOOKED == 0 && (seen || holds) {
            let look = graph::observe_more(paint, || t.look(node, size));
            let mut p = place.borrow_mut();
            look_changed = p.look != look;
            p.flags |= LOOKED;
            let old = std::mem::replace(&mut p.look, look);
            drop(p);
            drop(old);
        }
        let mut p = place.borrow_mut();
        p.flags = p.flags & !BELOW | PLACED;
        (p.geometry, p.at) = (g, inner.at);
        let moved = why.moved || inner.at != old.1;
        let resized = size != [old.0[2], old.0[3]];
        let mut children = Why { moved, repaint: why.repaint };

        if holds {
            let was_open = p.flags & OPEN != 0;
            let mut open = true;
            match &p.look {
                Look::Clip(frame) => {
                    open = inner.cut(size, frame.as_deref(), &mut self.rounds, self.scale);
                    children.moved |= look_changed || resized;
                    let round = inner.rounds > around.rounds;
                    children.repaint |= (round && (look_changed || resized)) || (look_changed && was_open);
                }
                Look::Fade(by) => {
                    inner.alpha *= by;
                    open = inner.alpha != 0.0;
                    children.repaint |= look_changed;
                }
                _ => {}
            }
            let visible = if open { inner.visible(&self.rounds[..inner.rounds], self.scale) } else { None };
            // Without a clip, they can be anywhere.
            p.drawn = visible.unwrap_or_default();
            if visible.is_none() {
                p.flags &= !OPEN;
                drop(p);
                if was_open {
                    self.withdraw_inside(t, node);
                }
                self.rounds.truncate(around.rounds);
                return;
            }
            p.flags |= OPEN;
            children.moved |= !was_open;
        } else {
            let drawn = match (&p.look, visible) {
                (Look::None, _) | (_, None) => Rect::default(),
                _ if !seen => Rect::default(),
                (look, Some(v)) => {
                    let mut r = pixels([0.0, 0.0, size[0], size[1]], inner.at, self.scale).round_out();
                    if matches!(look, Look::Text(p, _) if !p.clipped) {
                        // Some letters come out of their place a little.
                        r = r.grown(2);
                    }
                    r.and(&v).unwrap_or_default()
                }
            };
            if look_changed || why.repaint || resized || inner.at != old.1 || drawn != old.2 {
                self.region.add(old.2);
                self.region.add(drawn);
            }
            p.drawn = drawn;
        }
        drop(p);

        let mut i = node + 1;
        while i < def.end {
            if children.moved || children.repaint || needed(t, i) {
                self.element(t, i, inner, children);
            }
            i = t.node(i).end;
        }
        self.rounds.truncate(around.rounds);
    }

    /// The children of an element are not seen any more.
    fn withdraw_inside(&mut self, t: &Rc<Tree>, node: u32) {
        let mut i = node + 1;
        while i < t.node(node).end {
            self.withdraw(t, i);
            i = t.node(i).end;
        }
    }

    pub fn withdraw(&mut self, t: &Rc<Tree>, node: u32) {
        let def = t.node(node);
        if def.class == REPEATER {
            t.each_row(def.geom, |row| self.withdraw(row, 0));
            return;
        }
        let mut p = t.places[node as usize].borrow_mut();
        if matches!(p.look, Look::Clip(_) | Look::Fade(_)) {
            if p.flags & OPEN == 0 {
                return;
            }
            p.flags &= !OPEN;
        } else {
            self.region.add(p.drawn);
        }
        p.drawn = Rect::default();
        drop(p);
        self.withdraw_inside(t, node);
    }
}

/// What the elements of a tree that is going away were painted on.
pub fn drawn(t: &Tree, region: &mut Region) {
    for p in &t.places {
        let p = p.borrow();
        if !matches!(p.look, Look::Clip(_) | Look::Fade(_)) {
            region.add(p.drawn);
        }
    }
}

/// Something in it, or it, has to be painted.
pub fn needed(t: &Tree, node: u32) -> bool {
    let f = t.places[node as usize].borrow().flags;
    f & PLACED == 0 || f & BELOW != 0
}

/// The elements there are, one a line: for looking into what is not seen.
pub fn describe(t: &Rc<Tree>, node: u32, at: [f32; 2], deep: usize, out: &mut String) {
    use std::fmt::Write;
    let def = t.node(node);
    if def.class == REPEATER {
        return t.each_row(def.geom, |row| describe(row, 0, at, deep, out));
    }
    let g = t.geometry(node);
    let at = [at[0] + g[0], at[1] + g[1]];
    let p = t.places[node as usize].borrow();
    let _ = write!(
        out,
        "{:deep$}{} class {} at {at:?} size {:?} drawn {:?}",
        "",
        t.def.name,
        def.class,
        [g[2], g[3]],
        p.drawn
    );
    if def.class == item::TEXT {
        let _ = write!(out, " {:?} {:?}", t.string(node, item::text::TEXT), t.style(node));
    }
    out.push('\n');
    let mut i = node + 1;
    while i < def.end {
        describe(t, i, at, deep + 1, out);
        i = t.node(i).end;
    }
}

/// Paints what there is on the areas of a canvas.
pub struct Painter<'a> {
    pub size: [i32; 2],
    pub scale: f32,
    pub canvas: Canvas<'a>,
    rounds: Vec<Shape>,
}

impl<'a> Painter<'a> {
    pub fn new(size: [i32; 2], scale: f32, canvas: Canvas<'a>) -> Self {
        Self { size, scale, canvas, rounds: Vec::new() }
    }

    /// What is behind everything.
    fn background(&mut self, b: &Brush) {
        let all = Rect::new(0, 0, self.size[0], self.size[1]);
        self.canvas.clear(0);
        self.canvas.paint(all, &[], &Paint::new(b, 255, &all.into(), self.scale));
    }

    pub fn tree(&mut self, t: &Rc<Tree>, at: [f32; 2]) {
        self.rounds.clear();
        self.element(t, 0, Around::new(self.size, self.scale, at));
    }

    fn element(&mut self, t: &Rc<Tree>, node: u32, around: Around) {
        let def = t.node(node);
        if def.class == REPEATER {
            return t.each_row(def.geom, |row| self.element(row, 0, around));
        }
        let p = t.places[node as usize].borrow();
        let size = [p.geometry[2], p.geometry[3]];
        let mut inner = around.moved([p.geometry[0], p.geometry[1]]);
        let touched = self.canvas.touches(&p.drawn);
        match &p.look {
            Look::Clip(_) | Look::Fade(_) if !touched || p.flags & OPEN == 0 => return,
            Look::Clip(frame) => {
                if !inner.cut(size, frame.as_deref(), &mut self.rounds, self.scale) {
                    return self.rounds.truncate(around.rounds);
                }
            }
            Look::Fade(by) => inner.alpha *= by,
            Look::None => {}
            look => {
                if touched && inner.alpha > 0.01 && inner.is_seen(size) {
                    if let Some(v) = inner.visible(&self.rounds[..inner.rounds], self.scale) {
                        self.look(look, &inner, size, v);
                    }
                }
            }
        }
        drop(p);
        let mut i = node + 1;
        while i < def.end {
            self.element(t, i, inner);
            i = t.node(i).end;
        }
        self.rounds.truncate(around.rounds);
    }

    fn look(&mut self, look: &Look, around: &Around, size: [f32; 2], visible: Rect) {
        let area = pixels([0.0, 0.0, size[0], size[1]], around.at, self.scale);
        let alpha = round(around.alpha.clamp(0.0, 1.0) * 255.0) as u32;
        match look {
            Look::Back(b) => self.background(b),
            Look::Fill(b) => self.boxed(b, Color::default(), &Frame::default(), &area, visible, alpha),
            Look::Box(b) => self.boxed(&b.fill, b.line, &b.frame, &area, visible, alpha),
            Look::Text(placed, inks) => {
                let mut clip = visible;
                if placed.clipped {
                    let mut own = *around;
                    let Some(c) = shared(own.clip, [0.0, 0.0, size[0], size[1]]) else { return };
                    own.clip = c;
                    let Some(v) = own.visible(&self.rounds[..own.rounds], self.scale) else { return };
                    clip = v;
                }
                let scale = self.scale;
                // The part of a line that is selected, cut as an element would be.
                let part = |[x0, x1]: [f32; 2]| {
                    let a = pixels([x0 / scale, 0.0, (x1 - x0) / scale, 1.0], around.at, scale);
                    [round(a.x0) as i32, round(a.x1()) as i32]
                };
                let at = around.at.map(|v| v * scale);
                placed.draw(&mut self.canvas, at, clip, &self.rounds[..around.rounds], inks, around.alpha, part);
            }
            Look::Picture(p) => self.picture(p, &area, visible, alpha),
            Look::Curve(c) => self.curve(c, size, &area, visible, alpha),
            Look::None | Look::Clip(_) | Look::Fade(_) => {}
        }
    }

    fn boxed(&mut self, fill: &Brush, line: Color, frame: &Frame, area: &Area, visible: Rect, alpha: u32) {
        let whole = area.round();
        let Some(seen) = whole.and(&visible) else { return };
        let (shape, border) = frame.shape(whole, self.scale);
        let line = draw::premultiply(draw::with_opacity(line, alpha));
        let fill = Paint::new(fill, alpha, area, self.scale);
        if shape.is_round() || (border > 0 && line >> 24 != 0) {
            self.canvas.paint(seen, &self.rounds, &Rounded::new(shape, border, line, &fill));
        } else if !fill.is_clear() {
            self.canvas.paint(seen, &self.rounds, &fill);
        }
    }

    fn picture(&mut self, p: &Picture, area: &Area, visible: Rect, alpha: u32) {
        let [w, h] = p.image.dims().map(|v| v as f32);
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        // All of the picture goes here, in the middle; what comes out of the
        // element is not painted.
        let by = [area.width() / w, area.height() / h];
        let by = match p.fit {
            Fit::Fill => by,
            Fit::Contain => [by[0].min(by[1]); 2],
            Fit::Cover => [by[0].max(by[1]); 2],
            Fit::Preserve => [self.scale; 2],
        };
        let size = [w * by[0], h * by[1]];
        let middle = [area.x0 + (area.width() - size[0]) / 2.0, area.y0 + (area.height() - size[1]) / 2.0];
        let to = Area::new(middle[0], middle[1], size[0], size[1]).round();
        let Some(seen) = to.and(&area.round()).and_then(|r| r.and(&visible)) else { return };
        if !self.canvas.touches(&seen) {
            return;
        }
        let Some((data, premultiplied)) = p.image.pixels([to.width() as u32, to.height() as u32]) else { return };
        let what = Texture {
            pixels: data.as_slice(),
            size: [data.width() as i32, data.height() as i32],
            premultiplied,
            to,
            tint: (p.tint.alpha() > 0).then_some(p.tint),
            alpha,
        };
        self.canvas.paint(seen, &self.rounds, &what);
    }

    fn curve(&mut self, c: &Curve, size: [f32; 2], area: &Area, visible: Rect, alpha: u32) {
        let whole = area.round();
        let Some(seen) = whole.and(&visible) else { return };
        if alpha == 0 || !self.canvas.touches(&seen) {
            return;
        }
        let scale = self.scale;
        // One that is fitted leaves half a line on every side.
        let half = if c.fit == Fit::Preserve { 0.0 } else { c.width / 2.0 * scale };
        let at = [area.x0 - whole.x0 as f32 + half, area.y0 - whole.y0 as f32 + half];
        let place = |x: f32, y: f32| zeno::Vector::new(x * scale + at[0], y * scale + at[1]);
        let commands = c.outline.commands(c.fit, size, c.view, c.width, place);
        let mut paint = |b: &Brush, style: zeno::Style<'static>| {
            let paint = Paint::new(b, alpha, area, scale);
            if !paint.is_clear() {
                let mask = path::mask(&commands, style, whole.width() as u32, whole.height() as u32);
                self.canvas.paint(seen, &self.rounds, &Stencil { mask: &mask, area: whole, paint: &paint });
            }
        };
        paint(&c.fill, zeno::Fill::NonZero.into());
        if c.width > 0.0 {
            let mut s = zeno::Stroke::new(c.width * scale);
            s.cap(match c.cap {
                1 => zeno::Cap::Round,
                2 => zeno::Cap::Square,
                _ => zeno::Cap::Butt,
            });
            s.join(match c.join {
                1 => zeno::Join::Round,
                2 => zeno::Join::Bevel,
                _ => zeno::Join::Miter,
            });
            s.miter_limit(c.miter);
            paint(&c.stroke, s.into());
        }
    }
}

//! Painting pixels: areas, rounded shapes, gradients, pictures and masks.
//!
//! Every colour is multiplied by its alpha before it is mixed with others, and
//! every division goes to the nearest value.

use crate::value::{self, Brush, Color};
use std::ops::Range;

/// 0xAARRGGBB, the colours multiplied by the alpha: what windows want.
pub type Pixel = u32;

/// Whole pixels, from the top left corner to the one after the last.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Rect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl Rect {
    pub fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self { x0, y0, x1, y1 }
    }
    pub fn width(&self) -> i32 {
        self.x1 - self.x0
    }
    pub fn height(&self) -> i32 {
        self.y1 - self.y0
    }
    pub fn is_empty(&self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }
    pub fn area(&self) -> i64 {
        self.width().max(0) as i64 * self.height().max(0) as i64
    }
    pub fn and(&self, o: &Self) -> Option<Self> {
        let r = Self::new(self.x0.max(o.x0), self.y0.max(o.y0), self.x1.min(o.x1), self.y1.min(o.y1));
        (!r.is_empty()).then_some(r)
    }
    pub fn touches(&self, o: &Self) -> bool {
        self.and(o).is_some()
    }
    pub fn contains(&self, o: &Self) -> bool {
        self.x0 <= o.x0 && self.y0 <= o.y0 && self.x1 >= o.x1 && self.y1 >= o.y1
    }
    pub fn around(&self, o: &Self) -> Self {
        Self::new(self.x0.min(o.x0), self.y0.min(o.y0), self.x1.max(o.x1), self.y1.max(o.y1))
    }
    pub fn grown(&self, by: i32) -> Self {
        Self::new(self.x0 - by, self.y0 - by, self.x1 + by, self.y1 + by)
    }
}

/// Halves go up, also below zero.
pub fn round(v: f32) -> f32 {
    (v + 0.5).floor()
}

/// An area in pixels that need not be whole. It keeps its size and not its
/// end: taken back from the end it is not exactly the same.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub struct Area {
    pub x0: f32,
    pub y0: f32,
    width: f32,
    height: f32,
}

impl Area {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self { x0: x, y0: y, width, height }
    }
    pub fn width(&self) -> f32 {
        self.width
    }
    pub fn height(&self) -> f32 {
        self.height
    }
    pub fn x1(&self) -> f32 {
        self.x0 + self.width
    }
    pub fn y1(&self) -> f32 {
        self.y0 + self.height
    }
    pub fn round(&self) -> Rect {
        Rect::new(round(self.x0) as i32, round(self.y0) as i32, round(self.x1()) as i32, round(self.y1()) as i32)
    }
    /// All the pixels it touches.
    pub fn round_out(&self) -> Rect {
        Rect::new(self.x0.floor() as i32, self.y0.floor() as i32, self.x1().ceil() as i32, self.y1().ceil() as i32)
    }
    pub fn and(&self, o: &Self) -> Option<Self> {
        let (x0, y0) = (self.x0.max(o.x0), self.y0.max(o.y0));
        let (x1, y1) = (self.x1().min(o.x1()), self.y1().min(o.y1()));
        (x0 < x1 && y0 < y1).then(|| Self::new(x0, y0, x1 - x0, y1 - y0))
    }
}
impl From<Rect> for Area {
    fn from(r: Rect) -> Self {
        Self::new(r.x0 as f32, r.y0 as f32, r.width() as f32, r.height() as f32)
    }
}

const TWO: u32 = 0xff_00ff;

/// Two channels at a time, sixteen bits each: `v / 255`, to the nearest.
#[inline(always)]
fn by_255(v: u32) -> u32 {
    let v = v + 0x80_0080;
    ((v + ((v >> 8) & TWO)) >> 8) & TWO
}

/// Every channel of `c`, times `by`, divided by 255.
#[inline(always)]
pub fn scale(c: Pixel, by: u32) -> Pixel {
    by_255((c & TWO) * by) | by_255(((c >> 8) & TWO) * by) << 8
}

/// `c` painted over `under`.
#[inline(always)]
pub fn over(under: Pixel, c: Pixel) -> Pixel {
    c.wrapping_add(scale(under, 255 - (c >> 24)))
}

/// From `a` (0) to `b` (255).
#[inline(always)]
fn mix(a: Pixel, b: Pixel, at: u32) -> Pixel {
    let lane = |shift: u32| by_255((a >> shift & TWO) * (255 - at) + (b >> shift & TWO) * at) << shift;
    lane(0) | lane(8)
}

/// A colour with its channels multiplied by its alpha.
#[inline(always)]
pub fn premultiply(c: Color) -> Pixel {
    let c = c.bits();
    scale(c | 0xff00_0000, c >> 24)
}

pub fn with_opacity(c: Color, alpha: u32) -> Color {
    Color::argb(by_255(c.alpha() as u32 * alpha) as u8, c.red(), c.green(), c.blue())
}

/// Something that knows its colours: `out` is a piece of the line `y` that
/// starts at `x`.
pub trait Source {
    fn line(&self, x: i32, y: i32, out: &mut [Pixel]);

    /// Only one of its pixels.
    fn at(&self, x: i32, y: i32) -> Pixel {
        let mut p = [0];
        self.line(x, y, &mut p);
        p[0]
    }
}

pub struct Solid(pub Pixel);
impl Source for Solid {
    #[inline(always)]
    fn line(&self, _: i32, _: i32, out: &mut [Pixel]) {
        let c = self.0;
        match c >> 24 {
            255 => out.fill(c),
            0 => {}
            _ => out.iter_mut().for_each(|p| *p = over(*p, c)),
        }
    }
    fn at(&self, _: i32, _: i32) -> Pixel {
        self.0
    }
}

// ------------------------------------------------------------------ shapes

/// A rectangle with rounded corners: top left, top right, bottom right,
/// bottom left. The corners of a side are never longer than the side.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub struct Shape {
    pub area: Rect,
    pub radius: [f32; 4],
}

/// One end of a line of a shape: how round it is there, and how far the
/// middle of the line is from the centre of the corner.
#[derive(Clone, Copy, Default)]
struct End {
    radius: f32,
    away: f32,
}

impl End {
    /// How much of a pixel is inside, from 0 to 1. `x`: pixels from the end.
    /// The edge is taken as straight inside a pixel, and what counts is how
    /// far the middle of the pixel is from it.
    fn coverage(&self, x: i32) -> f32 {
        let across = self.radius - (x as f32 + 0.5);
        if across <= 0.0 {
            return 1.0;
        }
        (self.radius + 0.5 - across.hypot(self.away)).clamp(0.0, 1.0)
    }

    /// The first pixel with its middle at most this far from the centre.
    fn first(&self, reach: f32) -> i32 {
        let across = (reach.max(0.0).powi(2) - self.away.powi(2)).max(0.0).sqrt();
        (self.radius - across - 0.5).ceil().max(0.0) as i32
    }
}

/// A shape on a line of pixels.
#[derive(Clone, Copy)]
struct Slice {
    x0: i32,
    x1: i32,
    left: End,
    right: End,
}

impl Slice {
    /// The pixels it has something of.
    fn some(&self) -> Range<i32> {
        self.within(0.5)
    }
    /// The ones it has all of.
    fn all(&self) -> Range<i32> {
        self.within(-0.5)
    }
    fn within(&self, more: f32) -> Range<i32> {
        self.x0 + self.left.first(self.left.radius + more)..self.x1 - self.right.first(self.right.radius + more)
    }
    /// From 0 to 255.
    fn coverage(&self, x: i32) -> u32 {
        let c = self.left.coverage(x - self.x0).min(self.right.coverage(self.x1 - 1 - x));
        (c * 255.0 + 0.5) as u32
    }
}

impl Shape {
    fn slice(&self, y: i32) -> Slice {
        let a = &self.area;
        if y < a.y0 || y >= a.y1 {
            return Slice { x0: a.x0, x1: a.x0, left: End::default(), right: End::default() };
        }
        let (above, below) = ((y - a.y0) as f32 + 0.5, (a.y1 - y) as f32 - 0.5);
        let end = |top: f32, bottom: f32| {
            if above < top {
                End { radius: top, away: top - above }
            } else if below < bottom {
                End { radius: bottom, away: bottom - below }
            } else {
                End::default()
            }
        };
        let [tl, tr, br, bl] = self.radius;
        Slice { x0: a.x0, x1: a.x1, left: end(tl, bl), right: end(tr, br) }
    }

    /// The same shape, this much smaller on every side.
    pub fn inside(&self, by: i32) -> Self {
        Self { area: self.area.grown(-by), radius: self.radius.map(|r| (r - by as f32).max(0.0)) }
    }

    pub fn is_round(&self) -> bool {
        self.radius.iter().any(|r| *r > 0.0)
    }

    /// Some of its rounded corners is in this area.
    pub fn rounds(&self, area: &Rect) -> bool {
        let a = &self.area;
        let size = self.radius.map(|r| r.ceil() as i32);
        let [tl, tr, br, bl] = size;
        let places = [(a.x0, a.y0), (a.x1 - tr, a.y0), (a.x1 - br, a.y1 - br), (a.x0, a.y1 - bl)];
        debug_assert!(tl >= 0);
        places.iter().zip(size).any(|(&(x, y), r)| r > 0 && Rect::new(x, y, x + r, y + r).touches(area))
    }
}

/// A shape full of something, with a border inside.
pub struct Rounded<'a> {
    shape: Shape,
    /// What the border leaves, and its colour.
    inner: Option<(Shape, Pixel)>,
    fill: &'a Paint,
}

impl<'a> Rounded<'a> {
    pub fn new(shape: Shape, border: i32, line: Pixel, fill: &'a Paint) -> Self {
        let inner = (border > 0 && line >> 24 != 0).then(|| (shape.inside(border), line));
        Self { shape, inner, fill }
    }
}

impl Source for Rounded<'_> {
    fn line(&self, x0: i32, y: i32, out: &mut [Pixel]) {
        let x1 = x0 + out.len() as i32;
        let outer = self.shape.slice(y);
        let (some, all) = (outer.some(), outer.all());
        // From left to right: a border is painted over what is inside.
        let paint = |out: &mut [Pixel], from: i32, to: i32, border: bool| {
            let (from, to) = (from.max(x0), to.min(x1));
            if from >= to {
                return;
            }
            let out = &mut out[(from - x0) as usize..(to - x0) as usize];
            match self.inner {
                Some((_, line)) if border => {
                    if line >> 24 < 255 {
                        self.fill.line(from, y, out);
                    }
                    Solid(line).line(from, y, out);
                }
                _ => self.fill.line(from, y, out),
            }
        };
        let blend = |out: &mut [Pixel], from: i32, to: i32, color: &dyn Fn(i32) -> Pixel| {
            for x in from.max(x0)..to.min(x1) {
                let p = &mut out[(x - x0) as usize];
                *p = over(*p, color(x));
            }
        };
        let edge = |x: i32| match self.inner {
            Some((_, line)) if line >> 24 == 255 => line,
            Some((_, line)) => over(self.fill.at(x, y), line),
            None => self.fill.at(x, y),
        };
        let faded = |x: i32| scale(edge(x), outer.coverage(x));

        let start = all.start.max(some.start).min(some.end);
        let end = all.end.max(start);
        blend(out, some.start, start, &faded);
        match self.inner {
            None => paint(out, start, end, false),
            Some((shape, _)) => {
                let inner = shape.slice(y);
                let (i, whole) = (inner.some(), inner.all());
                let first = i.start.clamp(start, end);
                let last = i.end.clamp(first, end);
                let (from, to) = (whole.start.clamp(first, last), whole.end.clamp(first, last));
                let mixed = |x: i32| mix(edge(x), self.fill.at(x, y), inner.coverage(x));
                paint(out, start, first, true);
                blend(out, first, from, &mixed);
                paint(out, from, to, false);
                blend(out, to.max(from), last, &mixed);
                paint(out, last, end, true);
            }
        }
        blend(out, end, some.end, &faded);
    }
}

// ------------------------------------------------------------------ the canvas

/// Where a frame is painted, and which parts of it have to be.
pub struct Canvas<'a> {
    pub pixels: &'a mut [Pixel],
    pub stride: usize,
    /// They do not overlap, nor go outside.
    pub region: &'a [Rect],
}

impl Canvas<'_> {
    fn row(&mut self, x0: i32, x1: i32, y: i32) -> &mut [Pixel] {
        let from = y as usize * self.stride;
        &mut self.pixels[from + x0 as usize..from + x1 as usize]
    }

    pub fn touches(&self, area: &Rect) -> bool {
        self.region.iter().any(|r| r.touches(area))
    }

    /// Paints an area, which has to be inside the straight sides of the clips.
    pub fn paint(&mut self, area: Rect, clips: &[Shape], what: &impl Source) {
        for i in 0..self.region.len() {
            let Some(r) = self.region[i].and(&area) else { continue };
            let round = clips.iter().any(|c| c.rounds(&r));
            for y in r.y0..r.y1 {
                if round {
                    self.paint_cut(r.x0..r.x1, y, clips, what);
                } else {
                    what.line(r.x0, y, self.row(r.x0, r.x1, y));
                }
            }
        }
    }

    /// A line that some corner of the clips may cut.
    fn paint_cut(&mut self, x: Range<i32>, y: i32, clips: &[Shape], what: &impl Source) {
        let (mut some, mut all) = (x.clone(), x);
        for c in clips {
            let (s, a) = (c.slice(y).some(), c.slice(y).all());
            some = some.start.max(s.start)..some.end.min(s.end);
            all = all.start.max(a.start)..all.end.min(a.end);
        }
        let from = all.start.min(some.end);
        let to = all.end.max(from);
        if from < to {
            what.line(from, y, self.row(from, to, y));
        }
        for x in (some.start..from).chain(to..some.end) {
            let coverage = clips.iter().map(|c| c.slice(y).coverage(x)).min().unwrap_or(255);
            let c = scale(what.at(x, y), coverage);
            let p = &mut self.row(x, x + 1, y)[0];
            *p = over(*p, c);
        }
    }

    /// Makes everything of a colour, whatever there was.
    pub fn clear(&mut self, c: Pixel) {
        for i in 0..self.region.len() {
            let r = self.region[i];
            for y in r.y0..r.y1 {
                self.row(r.x0, r.x1, y).fill(c);
            }
        }
    }
}

// ------------------------------------------------------------------ colours

/// A colour or a gradient, ready to paint.
pub enum Paint {
    Solid(Pixel),
    Gradient(Gradient),
}

impl Paint {
    /// `area`: the element it fills. `unit`: the pixels of a unit.
    pub fn new(brush: &Brush, alpha: u32, area: &Area, unit: f32) -> Self {
        match brush {
            Brush::Gradient(g) if g.stops.len() > 1 => Self::Gradient(Gradient::new(g, alpha, area, unit)),
            _ => Self::Solid(premultiply(with_opacity(brush.color(), alpha))),
        }
    }
    /// Nothing of it is seen.
    pub fn is_clear(&self) -> bool {
        matches!(self, Self::Solid(c) if c >> 24 == 0)
    }
}

impl Source for Paint {
    fn line(&self, x: i32, y: i32, out: &mut [Pixel]) {
        match self {
            Self::Solid(c) => Solid(*c).line(x, y, out),
            Self::Gradient(g) => g.line(x, y, out),
        }
    }
    fn at(&self, x: i32, y: i32) -> Pixel {
        match self {
            Self::Solid(c) => *c,
            Self::Gradient(g) => g.colors[g.index(x, y)],
        }
    }
}

/// Colours that change along a line or away from a point.
pub struct Gradient {
    way: Way,
    /// From its start to its end, one for each pixel of the way.
    colors: Vec<Pixel>,
    opaque: bool,
}

/// How far each pixel is: 0 at the start of the gradient, 1 at its end.
#[derive(Clone, Copy)]
enum Way {
    /// At the corner of the window, and what each pixel adds.
    Line {
        start: f32,
        across: f32,
        down: f32,
    },
    Circle {
        center: [f32; 2],
        radius: f32,
    },
}

/// More colours than this are not told apart.
const COLORS: f32 = 1024.0;

impl Gradient {
    fn new(g: &value::Gradient, alpha: u32, area: &Area, unit: f32) -> Self {
        let (w, h) = (area.width(), area.height());
        let (way, length) = match g.shape {
            // As in CSS: it goes through the centre, and its ends are where the
            // corners of the area still get the first and the last colour.
            value::Shape::Linear(angle) => {
                let (sin, cos) = angle.to_radians().sin_cos();
                let length = ((w * sin).abs() + (h * cos).abs()).max(1e-3);
                let (across, down) = (sin / length, -cos / length);
                let middle = (area.x0 + w / 2.0 - 0.5) * across + (area.y0 + h / 2.0 - 0.5) * down;
                (Way::Line { start: 0.5 - middle, across, down }, length)
            }
            value::Shape::Circle(x, y, radius) => {
                let [x, y] = if x.is_nan() { [w / 2.0, h / 2.0] } else { [x * unit, y * unit] };
                let to_corner = x.max(w - x).hypot(y.max(h - y));
                let radius = if radius >= 0.0 { radius * unit } else { to_corner }.max(1e-3);
                (Way::Circle { center: [area.x0 + x - 0.5, area.y0 + y - 0.5], radius }, radius)
            }
        };
        let stops: Vec<_> = g.stops.iter().map(|s| (s.position, premultiply(with_opacity(s.color, alpha)))).collect();
        // Two for each pixel, whose middle is between two ends.
        let last = (length * 2.0).round().clamp(1.0, COLORS - 1.0) as usize;
        let colors: Vec<_> = (0..=last).map(|i| color_at(&stops, i as f32 / last as f32)).collect();
        let opaque = colors.iter().all(|c| c >> 24 == 255);
        Self { way, colors, opaque }
    }

    fn nearest(&self, at: f32) -> usize {
        (at.clamp(0.0, 1.0) * (self.colors.len() - 1) as f32 + 0.5) as usize
    }

    fn index(&self, x: i32, y: i32) -> usize {
        let (x, y) = (x as f32, y as f32);
        self.nearest(match self.way {
            Way::Line { start, across, down } => start + x * across + y * down,
            Way::Circle { center: [cx, cy], radius } => (x - cx).hypot(y - cy) / radius,
        })
    }
}

/// The colour of a place between the ones that are given.
fn color_at(stops: &[(f32, Pixel)], at: f32) -> Pixel {
    let after = stops.partition_point(|s| s.0 <= at);
    let Some(&(end, b)) = stops.get(after) else { return stops[after - 1].1 };
    let Some(&(start, a)) = after.checked_sub(1).and_then(|i| stops.get(i)) else { return b };
    let part = (at - start) / (end - start);
    [24, 16, 8, 0].iter().fold(0, |all, shift| {
        let [a, b] = [a, b].map(|c| (c >> shift & 0xff) as f32);
        all | ((a + (b - a) * part + 0.5) as u32) << shift
    })
}

impl Source for Gradient {
    fn line(&self, x: i32, y: i32, out: &mut [Pixel]) {
        if let Way::Line { across, .. } = self.way {
            if across.abs() < 1e-7 {
                return Solid(self.colors[self.index(x, y)]).line(x, y, out);
            }
        }
        for (x, p) in (x..).zip(out) {
            let c = self.colors[self.index(x, y)];
            *p = if self.opaque { c } else { over(*p, c) };
        }
    }
}

// ------------------------------------------------------------------ pictures

/// A colour where a mask says, and as much as it says: letters and curves.
pub struct Stencil<'a> {
    pub mask: &'a [u8],
    /// The pixels the mask is for.
    pub area: Rect,
    pub paint: &'a Paint,
}

impl Source for Stencil<'_> {
    fn line(&self, x: i32, y: i32, out: &mut [Pixel]) {
        let from = (y - self.area.y0) * self.area.width() + x - self.area.x0;
        let mask = &self.mask[from as usize..];
        for ((x, p), &m) in (x..).zip(out).zip(mask) {
            if m > 0 {
                *p = over(*p, scale(self.paint.at(x, y), m as u32));
            }
        }
    }
}

/// A picture that fills an area: each pixel is the one of the picture that is
/// under its middle.
pub struct Texture<'a> {
    pub pixels: &'a [crate::image::PixelRgba],
    pub size: [i32; 2],
    /// The colours are already multiplied by their alpha.
    pub premultiplied: bool,
    /// Where all of it goes.
    pub to: Rect,
    /// Its shape in this colour, instead of its own ones.
    pub tint: Option<Color>,
    pub alpha: u32,
}

impl Source for Texture<'_> {
    fn line(&self, x: i32, y: i32, out: &mut [Pixel]) {
        let [w, h] = self.size;
        // With 16 bits after the point.
        let step = ((w as i64) << 16) / self.to.width().max(1) as i64;
        let row = (y - self.to.y0) as i64 * 2 + 1;
        let row = (row * h as i64 / (2 * self.to.height().max(1) as i64)).clamp(0, h as i64 - 1) as usize;
        let row = &self.pixels[row * w as usize..][..w as usize];
        let mut at = (x - self.to.x0) as i64 * step + step / 2;
        let tint = self.tint.map(|c| premultiply(with_opacity(c, self.alpha)));
        for p in out {
            let t = row[((at >> 16) as usize).min(row.len() - 1)];
            at += step;
            if t.a == 0 {
                continue;
            }
            let c = match tint {
                Some(tint) => scale(tint, t.a as u32),
                None => {
                    let alpha = if self.premultiplied { t.a } else { 255 };
                    let c = (alpha as u32) << 24 | (t.r as u32) << 16 | (t.g as u32) << 8 | t.b as u32;
                    let by = if self.premultiplied { self.alpha } else { by_255(t.a as u32 * self.alpha) };
                    if by == 255 { c } else { scale(c, by) }
                }
            };
            *p = over(*p, c);
        }
    }
}

/// The parts of a window to paint again: a few areas that do not overlap.
#[derive(Clone, Default, Debug)]
pub struct Region(Vec<Rect>);

/// With more, the ones that waste the least are joined.
const AREAS: usize = 8;

impl Region {
    pub fn areas(&self) -> &[Rect] {
        &self.0
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn add(&mut self, r: Rect) {
        if r.is_empty() || self.0.iter().any(|a| a.contains(&r)) {
            return;
        }
        let mut r = r;
        loop {
            // It takes in the ones it overlaps, and may then overlap others.
            while let Some(i) = self.0.iter().position(|a| a.touches(&r)) {
                r = r.around(&self.0.swap_remove(i));
            }
            if self.0.len() < AREAS {
                return self.0.push(r);
            }
            let waste = |a: &Rect| a.around(&r).area() - a.area();
            let i = (0..self.0.len()).min_by_key(|&i| waste(&self.0[i])).unwrap();
            r = r.around(&self.0.swap_remove(i));
        }
    }

    pub fn add_all(&mut self, o: &Self) {
        o.0.iter().for_each(|r| self.add(*r));
    }

    /// Only what is inside `r`.
    pub fn within(mut self, r: &Rect) -> Self {
        self.0 = self.0.iter().filter_map(|a| a.and(r)).collect();
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blending_goes_to_the_nearest() {
        for v in 0..=255 {
            for by in 0..=255 {
                let near = (v * by * 2 + 255) / 510;
                assert_eq!(scale(v << 16 | v, by), near << 16 | near);
            }
        }
        // Over anything, nothing changes nothing and everything hides it.
        for c in [0, 0xff10_2030, 0x8040_2010] {
            assert_eq!(over(c, 0), c);
            assert_eq!(over(c, 0xff01_0203), 0xff01_0203);
            assert_eq!((mix(c, 0xffff_ffff, 0), mix(c, 0xffff_ffff, 255)), (c, 0xffff_ffff));
        }
        // No channel goes past the alpha, nor into the one beside it.
        for a in 0..=255 {
            for b in (0..=255).step_by(5) {
                let c = |a| premultiply(Color::argb(a as u8, 255, 255, 255));
                let out = over(c(b), c(a));
                let alpha = out >> 24;
                assert_eq!(out, alpha * 0x0101_0101, "{a} {b}");
            }
        }
    }

    /// The pixels of a shape, one letter each: how much there is, from 0 to 9.
    fn drawn(what: &impl Source, w: i32, h: i32) -> Vec<Vec<u32>> {
        let mut pixels = vec![0; (w * h) as usize];
        let region = [Rect::new(0, 0, w, h)];
        Canvas { pixels: &mut pixels, stride: w as usize, region: &region }.paint(region[0], &[], what);
        pixels.chunks(w as usize).map(|r| r.iter().map(|p| p >> 24).collect()).collect()
    }

    #[test]
    fn a_circle_is_round() {
        let paint = Paint::Solid(0xffff_ffff);
        for size in [5, 8, 21, 40] {
            let area = Rect::new(0, 0, size, size);
            let radius = [size as f32 / 2.0; 4];
            let all = drawn(&Rounded::new(Shape { area, radius }, 0, 0, &paint), size, size);
            let sum: u32 = all.iter().flatten().sum();
            let area = std::f32::consts::PI * (size as f32 / 2.0).powi(2);
            assert!((sum as f32 / 255.0 - area).abs() < area * 0.02 + 0.3, "{size}: {} {area}", sum as f32 / 255.0);
            for (y, row) in all.iter().enumerate() {
                for x in 0..row.len() {
                    // The same from the four sides.
                    assert_eq!(row[x], all[x][y]);
                    assert_eq!(row[x], row[row.len() - 1 - x]);
                    assert_eq!(row[x], all[all.len() - 1 - y][x]);
                }
            }
        }
    }

    #[test]
    fn a_border_covers_what_it_should() {
        // Both of the same colour: as if there was none.
        let paint = Paint::Solid(0xffff_ffff);
        let shape = Shape { area: Rect::new(1, 1, 31, 19), radius: [9.0, 3.0, 0.0, 6.5] };
        let plain = drawn(&Rounded::new(shape, 0, 0, &paint), 32, 20);
        assert_eq!(drawn(&Rounded::new(shape, 2, 0xffff_ffff, &paint), 32, 20), plain);
        // Without anything inside, only the border.
        let clear = Paint::Solid(0);
        let ring = drawn(&Rounded::new(shape, 2, 0xffff_ffff, &clear), 32, 20);
        assert_eq!(
            (ring[10][1], ring[10][2], ring[10][3], ring[10][30], ring[1][16], ring[3][16]),
            (255, 255, 0, 255, 255, 0)
        );
        // Cut by its own shape, a full area is the shape.
        let mut pixels = vec![0; 32 * 20];
        let region = [Rect::new(0, 0, 32, 20)];
        Canvas { pixels: &mut pixels, stride: 32, region: &region }.paint(shape.area, &[shape], &paint);
        assert!(pixels.iter().map(|p| p >> 24).eq(plain.into_iter().flatten()));
    }

    #[test]
    fn gradients_reach_both_ends() {
        let g = |angle| value::Gradient {
            shape: value::Shape::Linear(angle),
            stops: [(0.0, 0xff00_0000), (1.0, 0xffff_ffff)]
                .map(|(position, c)| value::Stop { position, color: Color::from_bits(c) })
                .into(),
        };
        let area = Rect::new(0, 0, 40, 100);
        // Down, up, to the right.
        for (angle, first, last) in [(180.0, (20, 0), (20, 99)), (0.0, (20, 99), (20, 0)), (90.0, (0, 50), (39, 50))] {
            let g = Gradient::new(&g(angle), 255, &area.into(), 1.0);
            let at = |(x, y)| g.at(x, y) & 0xff;
            assert!(at(first) < 6 && at(last) > 249, "{angle}: {} {}", at(first), at(last));
            assert!((125..=131).contains(&at((20, 50))), "{angle}: {}", at((20, 50)));
        }
    }

    #[test]
    fn areas_do_not_overlap() {
        let mut seed = 7u32;
        let mut next = |n: i32| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 16) as i32 % n
        };
        for _ in 0..500 {
            let mut region = Region::default();
            let mut all = Vec::new();
            for _ in 0..30 {
                let (x, y) = (next(400), next(300));
                let r = Rect::new(x, y, x + 1 + next(60), y + 1 + next(40));
                region.add(r);
                all.push(r);
            }
            let a = region.areas();
            assert!(a.len() <= AREAS);
            for (i, r) in a.iter().enumerate() {
                assert!(a[i + 1..].iter().all(|o| !o.touches(r)));
            }
            // All of what was added is there.
            for r in all {
                assert!(a.iter().any(|a| a.contains(&r)));
            }
        }
    }
}

//! The values the interface works with.

use crate::image::Image;
use crate::model::AnyModel;
use std::rc::Rc;
use std::sync::Arc;

/// Text that is shared, not copied. Can go to other threads.
#[derive(Clone, Default)]
pub struct SharedText(Option<Arc<str>>);

impl SharedText {
    pub const fn new() -> Self {
        Self(None)
    }
    pub fn as_str(&self) -> &str {
        self.0.as_deref().unwrap_or("")
    }
}

impl std::ops::Deref for SharedText {
    type Target = str;
    fn deref(&self) -> &str {
        self.as_str()
    }
}
impl AsRef<str> for SharedText {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}
impl std::borrow::Borrow<str> for SharedText {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}
impl From<&str> for SharedText {
    fn from(s: &str) -> Self {
        Self((!s.is_empty()).then(|| s.into()))
    }
}
impl From<String> for SharedText {
    fn from(s: String) -> Self {
        s.as_str().into()
    }
}
impl From<&String> for SharedText {
    fn from(s: &String) -> Self {
        s.as_str().into()
    }
}
impl From<&SharedText> for SharedText {
    fn from(s: &SharedText) -> Self {
        s.clone()
    }
}
impl From<char> for SharedText {
    fn from(c: char) -> Self {
        (&*c.encode_utf8(&mut [0; 4])).into()
    }
}
impl From<SharedText> for String {
    fn from(s: SharedText) -> Self {
        s.as_str().to_string()
    }
}
impl std::fmt::Display for SharedText {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        std::fmt::Display::fmt(self.as_str(), f)
    }
}
impl std::fmt::Debug for SharedText {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        std::fmt::Debug::fmt(self.as_str(), f)
    }
}
impl PartialEq for SharedText {
    fn eq(&self, o: &Self) -> bool {
        match (&self.0, &o.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
            (None, None) => true,
            _ => false,
        }
    }
}
impl Eq for SharedText {}
impl PartialOrd for SharedText {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for SharedText {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.as_str().cmp(o.as_str())
    }
}
impl std::hash::Hash for SharedText {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.as_str().hash(h)
    }
}
macro_rules! eq_text {
    ($($t:ty),*) => {$(
        impl PartialEq<$t> for SharedText {
            fn eq(&self, o: &$t) -> bool { self.as_str() == &o[..] }
        }
        impl PartialEq<SharedText> for $t {
            fn eq(&self, o: &SharedText) -> bool { &self[..] == o.as_str() }
        }
    )*};
}
eq_text!(str, &str, String);

/// A colour, eight bits a channel, not premultiplied.
#[derive(Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Color(u32);

impl std::fmt::Debug for Color {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "#{:08x}", self.0)
    }
}

impl Color {
    pub const fn from_bits(c: u32) -> Self {
        Self(c)
    }
    pub const fn argb(a: u8, r: u8, g: u8, b: u8) -> Self {
        Self((a as u32) << 24 | (r as u32) << 16 | (g as u32) << 8 | b as u32)
    }
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self::argb(255, r, g, b)
    }
    pub const fn bits(self) -> u32 {
        self.0
    }
    pub const fn alpha(self) -> u8 {
        (self.0 >> 24) as u8
    }
    pub const fn red(self) -> u8 {
        (self.0 >> 16) as u8
    }
    pub const fn green(self) -> u8 {
        (self.0 >> 8) as u8
    }
    pub const fn blue(self) -> u8 {
        self.0 as u8
    }

    /// Red, green and blue changed with `f`, from 0 to 255 or more: what does
    /// not fit is the most there is.
    fn each(self, f: impl Fn(f32) -> f32) -> Self {
        let [r, g, b] = [self.red(), self.green(), self.blue()].map(|c| f(c as f32).round() as u8);
        Self::argb(self.alpha(), r, g, b)
    }

    /// `alpha` from 0 to 1.
    pub fn with_opacity(self, alpha: f32) -> Self {
        Self(self.0 & 0xff_ffff | ((alpha * 255.0).round() as u8 as u32) << 24)
    }

    /// With a part of its alpha taken away.
    pub fn faded(self, part: f32) -> Self {
        self.with_opacity(self.alpha() as f32 / 255.0 * (1.0 - part))
    }

    /// The same hue with more light, or with less.
    pub fn lighter(self, part: f32) -> Self {
        self.each(|c| c * (1.0 + part))
    }
    pub fn deeper(self, part: f32) -> Self {
        self.each(|c| c / (1.0 + part))
    }

    /// `part` of this colour and the rest of the other. Each one counts as
    /// much as it covers: what cannot be seen does not tint the result.
    pub fn mix(self, other: Self, part: f32) -> Self {
        let part = part.clamp(0.0, 1.0);
        let (mine, its) = (self.alpha() as f32 * part, other.alpha() as f32 * (1.0 - part));
        let all = mine + its;
        if all <= 0.0 {
            return Self::default();
        }
        let of = |a: u8, b: u8| ((a as f32 * mine + b as f32 * its) / all).round() as u8;
        Self::argb(
            all.round() as u8,
            of(self.red(), other.red()),
            of(self.green(), other.green()),
            of(self.blue(), other.blue()),
        )
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Stop {
    pub color: Color,
    pub position: f32,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Shape {
    /// Its angle in degrees.
    Linear(f32),
    /// Centre and radius, in logical pixels.
    Circle(f32, f32, f32),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Gradient {
    pub shape: Shape,
    pub stops: Vec<Stop>,
}

/// What an area is painted with.
#[derive(Clone, PartialEq, Debug)]
pub enum Brush {
    Solid(Color),
    Gradient(Rc<Gradient>),
}

impl Default for Brush {
    fn default() -> Self {
        Self::Solid(Color::default())
    }
}
impl From<Color> for Brush {
    fn from(c: Color) -> Self {
        Self::Solid(c)
    }
}

impl Brush {
    pub fn color(&self) -> Color {
        match self {
            Self::Solid(c) => *c,
            Self::Gradient(g) => g.stops.first().map_or(Color::default(), |s| s.color),
        }
    }

    pub fn is_transparent(&self) -> bool {
        matches!(self, Self::Solid(c) if c.alpha() == 0)
    }

    pub fn is_opaque(&self) -> bool {
        match self {
            Self::Solid(c) => c.alpha() == 255,
            Self::Gradient(g) => !g.stops.is_empty() && g.stops.iter().all(|s| s.color.alpha() == 255),
        }
    }

    pub fn map(&self, f: impl Fn(Color) -> Color) -> Self {
        match self {
            Self::Solid(c) => Self::Solid(f(*c)),
            Self::Gradient(g) => {
                let stops = g.stops.iter().map(|s| Stop { color: f(s.color), ..*s }).collect();
                Self::Gradient(Rc::new(Gradient { shape: g.shape, stops }))
            }
        }
    }

    /// On the way from this one to `to`; `t`, from 0 to 1. Gradients that are
    /// not alike have nothing in between.
    pub fn between(&self, to: &Self, t: f32) -> Self {
        match (self, to) {
            (Self::Solid(a), Self::Solid(b)) => Self::Solid(b.mix(*a, t)),
            (Self::Solid(a), Self::Gradient(_)) => to.map(|c| c.mix(*a, t)),
            (Self::Gradient(_), Self::Solid(b)) => self.map(|c| b.mix(c, t)),
            (Self::Gradient(a), Self::Gradient(b)) if a.shape == b.shape && a.stops.len() == b.stops.len() => {
                let stop = |(a, b): (&Stop, &Stop)| Stop {
                    color: b.color.mix(a.color, t),
                    position: a.position + (b.position - a.position) * t,
                };
                let stops = a.stops.iter().zip(&b.stops).map(stop).collect();
                Self::Gradient(Rc::new(Gradient { shape: b.shape, stops }))
            }
            _ => to.clone(),
        }
    }
}

/// The room something asks for in one direction.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Room {
    pub least: f32,
    pub wanted: f32,
    pub most: f32,
    /// How much of what is left over it takes, next to the others.
    pub grow: f32,
}

impl Room {
    /// Anything will do, and it does not grow.
    pub const ANY: Self = Self { least: 0.0, wanted: 0.0, most: f32::MAX, grow: 0.0 };

    /// The parts in the order a design's code names them.
    pub fn of(parts: [f32; 4]) -> Self {
        let [least, wanted, most, grow] = parts;
        Self { least, wanted, most, grow }
    }

    pub fn part(&self, i: u32) -> f32 {
        [self.least, self.wanted, self.most, self.grow][i as usize]
    }

    /// `size` brought within the limits; the least wins.
    pub fn limit(&self, size: f32) -> f32 {
        size.min(self.most).max(self.least)
    }

    /// The size it takes when there is room for everyone.
    pub fn size(&self) -> f32 {
        self.limit(self.wanted)
    }

    /// What suits two things that share the same place.
    pub fn both(&self, o: &Self) -> Self {
        Self {
            least: self.least.max(o.least),
            wanted: self.wanted.max(o.wanted),
            most: self.most.min(o.most),
            grow: self.grow.min(o.grow),
        }
    }
}

impl Default for Room {
    fn default() -> Self {
        Self::ANY
    }
}

pub type Handler = Rc<dyn Fn(&[Value]) -> Value>;

/// Any value of the interface. `Void` stands for the first value of
/// whatever is expected.
#[derive(Clone, Default)]
pub enum Value {
    #[default]
    Void,
    Num(f64),
    Bool(bool),
    Str(SharedText),
    Color(Color),
    Gradient(Rc<Gradient>),
    Image(Image),
    Room(Room),
    /// x, y, width, height
    Rect([f32; 4]),
    /// Fields in alphabetical order.
    Struct(Rc<[Value]>),
    Model(Rc<dyn AnyModel>),
    Places(Rc<crate::layout::Places>),
    Path(crate::path::Outline),
    Handler(Handler),
}

impl PartialEq for Value {
    fn eq(&self, o: &Self) -> bool {
        use Value::*;
        match (self, o) {
            (Void, Void) => true,
            (Num(a), Num(b)) => a == b,
            (Bool(a), Bool(b)) => a == b,
            (Str(a), Str(b)) => a == b,
            (Color(a), Color(b)) => a == b,
            (Gradient(a), Gradient(b)) => Rc::ptr_eq(a, b) || a == b,
            (Image(a), Image(b)) => a == b,
            (Room(a), Room(b)) => a == b,
            (Rect(a), Rect(b)) => a == b,
            (Struct(a), Struct(b)) => Rc::ptr_eq(a, b) || a == b,
            (Model(a), Model(b)) => crate::model::same(&**a, &**b),
            (Places(a), Places(b)) => Rc::ptr_eq(a, b) || a == b,
            (Path(a), Path(b)) => a == b,
            (Handler(a), Handler(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl std::fmt::Debug for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Void => write!(f, "-"),
            Self::Num(n) => write!(f, "{n}"),
            Self::Bool(b) => write!(f, "{b}"),
            Self::Str(s) => write!(f, "{s:?}"),
            Self::Color(c) => write!(f, "{c:?}"),
            Self::Gradient(g) => write!(f, "{g:?}"),
            Self::Image(i) => write!(f, "{i:?}"),
            Self::Room(i) => write!(f, "{i:?}"),
            Self::Rect(r) => write!(f, "{r:?}"),
            Self::Struct(s) => write!(f, "{s:?}"),
            Self::Model(m) => write!(f, "model of {}", m.count()),
            Self::Places(p) => write!(f, "{p:?}"),
            Self::Path(_) => write!(f, "Path"),
            Self::Handler(_) => write!(f, "fn"),
        }
    }
}

impl Value {
    pub fn num(&self) -> f64 {
        match self {
            Self::Num(n) => *n,
            Self::Bool(b) => *b as u8 as f64,
            _ => 0.0,
        }
    }
    pub fn f32(&self) -> f32 {
        self.num() as f32
    }
    pub fn bool(&self) -> bool {
        matches!(self, Self::Bool(true))
    }
    pub fn str(&self) -> SharedText {
        match self {
            Self::Str(s) => s.clone(),
            _ => SharedText::new(),
        }
    }
    pub fn color(&self) -> Color {
        match self {
            Self::Color(c) => *c,
            Self::Gradient(_) => self.brush().color(),
            _ => Color::default(),
        }
    }
    pub fn brush(&self) -> Brush {
        match self {
            Self::Color(c) => Brush::Solid(*c),
            Self::Gradient(g) => Brush::Gradient(g.clone()),
            _ => Brush::default(),
        }
    }
    pub fn image(&self) -> Image {
        match self {
            Self::Image(i) => i.clone(),
            _ => Image::default(),
        }
    }
    pub fn room(&self) -> Room {
        match self {
            Self::Room(i) => *i,
            _ => Room::default(),
        }
    }
    pub fn rect(&self) -> [f32; 4] {
        match self {
            Self::Rect(r) => *r,
            _ => [0.0; 4],
        }
    }
    pub fn field(&self, i: usize) -> Value {
        match self {
            Self::Struct(s) => s.get(i).cloned().unwrap_or_default(),
            _ => Value::Void,
        }
    }
    /// A part of a place a layout gave (see `Places::get`).
    pub fn placed(&self, part: u32, row: usize) -> f32 {
        if let Self::Places(p) = self { p.get(part, row) } else { 0.0 }
    }
    pub fn model(&self) -> Option<Rc<dyn AnyModel>> {
        match self {
            Self::Model(m) => Some(m.clone()),
            _ => None,
        }
    }
    pub fn structure(fields: impl IntoIterator<Item = Value>) -> Self {
        Self::Struct(fields.into_iter().collect())
    }

    /// From this one to `to`, at `t` (animations).
    pub fn between(&self, to: &Self, t: f32) -> Self {
        match (self, to) {
            (Self::Num(a), Self::Num(b)) => {
                let (a, b) = (*a as f32, *b as f32);
                Self::Num((a + t * (b - a)) as f64)
            }
            (Self::Color(_) | Self::Gradient(_), Self::Color(_) | Self::Gradient(_)) => {
                self.brush().between(&to.brush(), t).into()
            }
            _ => to.clone(),
        }
    }
}

impl From<Brush> for Value {
    fn from(b: Brush) -> Self {
        match b {
            Brush::Solid(c) => Self::Color(c),
            Brush::Gradient(g) => Self::Gradient(g),
        }
    }
}

/// A type of the app's code that can go into a slot and come back.
pub trait Slot: Clone + Default + 'static {
    fn into_value(self) -> Value;
    fn from_value(v: &Value) -> Self;
}

macro_rules! slots {
    ($($t:ty: |$a:ident| $to:expr, |$v:ident| $from:expr;)*) => {$(
        impl Slot for $t {
            fn into_value(self) -> Value { let $a = self; $to }
            fn from_value($v: &Value) -> Self { $from }
        }
    )*};
}
slots! {
    f32: |x| Value::Num(x as f64), |v| v.f32();
    i32: |x| Value::Num(x as f64), |v| v.num() as i32;
    i64: |x| Value::Num(x as f64), |v| v.num() as i64;
    bool: |x| Value::Bool(x), |v| v.bool();
    SharedText: |x| Value::Str(x), |v| v.str();
    Color: |x| Value::Color(x), |v| v.color();
    Brush: |x| x.into(), |v| v.brush();
    Image: |x| Value::Image(x), |v| v.image();
    (): |_x| Value::Void, |_v| ();
}

/// A number as text, with the language's decimal separator.
pub fn number_text(n: f64, separator: char) -> SharedText {
    // Up to 2^24 a 32-bit number has every digit the design can have meant.
    let s = if n.abs() < 16_777_216.0 { (n as f32).to_string() } else { n.to_string() };
    localized(s, separator)
}

pub fn fixed_text(n: f64, digits: usize, separator: char) -> SharedText {
    localized(format!("{n:.digits$}"), separator)
}

fn localized(s: String, separator: char) -> SharedText {
    match separator {
        '.' => s.into(),
        c => s.replacen('.', c.encode_utf8(&mut [0; 4]), 1).into(),
    }
}

pub fn parse_number(s: &str, separator: char) -> Option<f32> {
    match separator {
        '.' => s.parse().ok(),
        _ if s.contains('.') => None,
        c => s.replace(c, ".").parse().ok(),
    }
}

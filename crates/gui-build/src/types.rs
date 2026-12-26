// SPDX-License-Identifier: GPL-3.0-or-later
//! The types of the design's language, its enumerations and structures, and
//! the elements everything else is made of.

use crate::lex::Unit;
use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt;
use std::rc::Rc;

pub type Name = &'static str;

/// The same text, once and forever: this only runs while building.
pub fn name(s: &str) -> Name {
    thread_local!(static ALL: RefCell<HashSet<Name>> = RefCell::default());
    ALL.with_borrow_mut(|all| match all.get(s) {
        Some(n) => n,
        None => {
            let n: Name = Box::leak(s.to_string().into_boxed_str());
            all.insert(n);
            n
        }
    })
}

#[derive(PartialEq, Debug)]
pub struct Enum {
    pub name: Name,
    pub values: &'static [Name],
}

#[derive(PartialEq, Debug)]
pub struct Struct {
    /// Empty when it is written on the spot: `{ a: 1 }`.
    pub name: Name,
    /// In alphabetical order.
    pub fields: Vec<(Name, Type)>,
}

#[derive(PartialEq, Debug, Clone)]
pub struct Signature {
    pub args: Vec<Type>,
    pub result: Type,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Type {
    Void,
    Bool,
    Int,
    Float,
    Percent,
    Length,
    /// A length in the screen's own pixels.
    Phx,
    Duration,
    Angle,
    /// What multiplying and dividing the above gives.
    Units(Vec<(Unit, i8)>),
    String,
    Color,
    Brush,
    Image,
    Path,
    /// What a `for` takes.
    Model,
    /// The sizes an element asks for.
    Room,
    /// The places a layout gives.
    Places,
    Array(Rc<Type>),
    Struct(Rc<Struct>),
    Enum(&'static Enum),
    Callback(Rc<Signature>),
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Type::Array(t) => write!(f, "[{t}]"),
            Type::Struct(s) if s.name.is_empty() => write!(f, "a structure"),
            Type::Struct(s) => write!(f, "{}", s.name),
            Type::Enum(e) => write!(f, "{}", e.name),
            Type::Units(_) => write!(f, "a product of units"),
            t => write!(f, "{}", format!("{t:?}").to_lowercase()),
        }
    }
}

impl Type {
    pub fn unit(&self) -> Option<Unit> {
        Some(match self {
            Type::Percent => Unit::Percent,
            Type::Length => Unit::Px,
            Type::Phx => Unit::Phx,
            Type::Duration => Unit::Ms,
            Type::Angle => Unit::Deg,
            _ => return None,
        })
    }

    pub fn of_unit(u: Unit) -> Type {
        match u {
            Unit::None => Type::Float,
            Unit::Percent => Type::Percent,
            Unit::Px => Type::Length,
            Unit::Phx => Type::Phx,
            Unit::Ms | Unit::Seconds => Type::Duration,
            Unit::Deg | Unit::Rad => Type::Angle,
        }
    }

    /// The units of any number.
    pub fn units(&self) -> Option<Vec<(Unit, i8)>> {
        match self {
            Type::Float | Type::Int => Some(Vec::new()),
            Type::Units(u) => Some(u.clone()),
            t => t.unit().map(|u| vec![(u, 1)]),
        }
    }

    pub fn of_units(mut u: Vec<(Unit, i8)>) -> Type {
        u.retain(|x| x.1 != 0);
        u.sort_by_key(|x| (-x.1, x.0 as u8));
        match u[..] {
            [] => Type::Float,
            [(unit, 1)] => Type::of_unit(unit),
            _ => Type::Units(u),
        }
    }

    pub fn is_number(&self) -> bool {
        self.units().is_some()
    }

    pub fn enumeration(&self) -> Option<&'static Enum> {
        if let Type::Enum(e) = self { Some(e) } else { None }
    }

    pub fn field(&self, n: &str) -> Option<(usize, Type)> {
        match self {
            Type::Struct(s) => s.fields.iter().position(|f| f.0 == n).map(|i| (i, s.fields[i].1.clone())),
            Type::Room => ROOM.iter().position(|f| *f == n).map(|i| (i, Type::Float)),
            _ => None,
        }
    }

    /// Whether a value of this type can be used where the other is wanted.
    pub fn converts(&self, to: &Type) -> bool {
        use Type::*;
        match (self, to) {
            (a, b) if a == b => true,
            (_, Void) => true,
            (Float | Int, Float | Int | String | Model) => true,
            (Length | Phx, Length | Phx) => true,
            (Percent, Float) => true,
            (Color, Brush) | (Brush, Color) => true,
            (Array(_), Model) => true,
            (Array(a), Array(b)) => **a == Void || a.converts(b),
            (Struct(a), Struct(b)) => {
                a.fields.iter().all(|(n, t)| match b.fields.iter().find(|f| f.0 == *n) {
                    Some(f) => t.converts(&f.1),
                    None => false,
                }) || b.fields.iter().all(|(n, t)| match a.fields.iter().find(|f| f.0 == *n) {
                    Some(f) => f.1.converts(t),
                    None => false,
                })
            }
            (a, b) => match (a.units(), b.units()) {
                (Some(a), Some(b)) => pixels(&a, &b).is_some(),
                _ => false,
            },
        }
    }
}

/// The power of the scale factor between two products of units that only
/// differ in the kind of pixel.
pub fn pixels(from: &[(Unit, i8)], to: &[(Unit, i8)]) -> Option<i8> {
    let of = |v: &[(Unit, i8)], u: Unit| v.iter().find(|x| x.0 == u).map_or(0, |x| x.1);
    let rest = |v: &[(Unit, i8)]| {
        let mut r: Vec<_> = v.iter().filter(|x| !matches!(x.0, Unit::Px | Unit::Phx)).copied().collect();
        r.sort_by_key(|x| x.0 as u8);
        r
    };
    if rest(from) != rest(to) {
        return None;
    }
    let (a, b) = (of(from, Unit::Phx) - of(to, Unit::Phx), of(to, Unit::Px) - of(from, Unit::Px));
    (a == b).then_some(a)
}

/// The parts of the room something asks for, in the order the engine wants.
pub const ROOM: [Name; 4] = ["least", "wanted", "most", "grow"];

macro_rules! enums {
    ($($(#[$m:meta])* $id:ident $name:literal [$($v:literal)*];)*) => {
        $($(#[$m])* pub static $id: Enum = Enum { name: $name, values: &[$($v),*] };)*
        /// Those a design can name.
        pub static ENUMS: &[&Enum] = &[$(&$id),*];
    };
}

enums! {
    TEXT_H "AlignAcross" ["start" "end" "left" "center" "right"];
    TEXT_V "AlignDown" ["top" "center" "bottom"];
    WRAP "Wrap" ["unbroken" "words" "anywhere"];
    OVERFLOW "TooLong" ["clip" "cut-short"];
    FITTING "Fit" ["fill" "contain" "cover" "as-is"];
    RENDERING "Sampling" ["smooth" "pixelated"];
    ALIGNMENT "Align" ["stretch" "center" "start" "end"];
    CURVE "Curve" ["even" "slowing"];
    POINTER_KIND "MouseKind" ["cancel" "down" "up" "move"];
    POINTER_BUTTON "MouseButton" ["other" "left" "right" "middle" "back" "forward"];
    EVENT_RESULT "Heard" ["reject" "accept"];
    LINE_CAP "LineCap" ["butt" "round" "square"];
    LINE_JOIN "LineJoin" ["miter" "round" "bevel"];
    CLOSE_POLICY "Closes" ["any-click" "click-outside" "never"];
    ORIENTATION "Orientation" ["horizontal" "vertical"];
    CURSOR "Cursor" [
        "default" "none" "help" "pointer" "progress" "wait" "crosshair" "text" "alias" "copy" "move" "no-drop"
        "not-allowed" "grab" "grabbing" "col-resize" "row-resize" "n-resize" "e-resize" "s-resize" "w-resize"
        "ne-resize" "nw-resize" "se-resize" "sw-resize" "ew-resize" "ns-resize" "nesw-resize" "nwse-resize"
    ];
    ROLE "Role" [
        "none" "button" "checkbox" "combobox" "groupbox" "image" "list" "slider" "spinbox" "tab" "tab-list"
        "tab-panel" "text" "table" "tree" "progress-indicator" "text-input" "switch" "list-item" "radio-button"
        "radio-group" "window-title-bar" "banner" "complementary" "content-asked_room" "form" "main" "navigation"
        "region" "search"
    ];
}

/// Structures the elements give or take.
pub fn structure(n: Name) -> Type {
    let fields = match n {
        "Point" => vec![("x", Type::Length), ("y", Type::Length)],
        "Size" => vec![("height", Type::Length), ("width", Type::Length)],
        // A picture's own pixels.
        "ImageSize" => vec![("height", Type::Int), ("width", Type::Int)],
        "HeldKeys" => {
            vec![("alt", Type::Bool), ("control", Type::Bool), ("meta", Type::Bool), ("shift", Type::Bool)]
        }
        "MouseEvent" => vec![
            ("button", Type::Enum(&POINTER_BUTTON)),
            ("kind", Type::Enum(&POINTER_KIND)),
            ("modifiers", structure("HeldKeys")),
        ],
        "WheelEvent" => {
            vec![("delta-x", Type::Length), ("delta-y", Type::Length), ("modifiers", structure("HeldKeys"))]
        }
        "KeyPress" => {
            vec![("modifiers", structure("HeldKeys")), ("repeat", Type::Bool), ("text", Type::String)]
        }
        "FontMetrics" => vec![
            ("ascent", Type::Length),
            ("cap-height", Type::Length),
            ("descent", Type::Length),
            ("x-height", Type::Length),
        ],
        "Motion" => vec![("curve", Type::Enum(&CURVE)), ("duration", Type::Duration)],
        n => unreachable!("the structure {n}"),
    };
    Type::Struct(Rc::new(Struct { name: n, fields }))
}

/// What an element is once its components are unfolded.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Base {
    Empty,
    Box,
    Text,
    Image,
    Path,
    Touch,
    Keys,
    Input,
    Mover,
    Window,
    Popup,
    Timer,
    Down,
    Across,
    PathStart,
    PathLine,
    PathArc,
    /// Only made by the compiler, around or inside others.
    Content,
    Clip,
    Opacity,
    Transform,
    /// Stands for a `for` or an `if`.
    Repeater,
    /// Has properties and nothing to see.
    Global,
}

impl Base {
    pub fn named(n: &str) -> Option<Base> {
        Some(match n {
            "" => Base::Empty,
            "Box" => Base::Box,
            "Text" => Base::Text,
            "Image" => Base::Image,
            "Path" => Base::Path,
            "Touch" => Base::Touch,
            "Keys" => Base::Keys,
            "Input" => Base::Input,
            "Mover" => Base::Mover,
            "Window" => Base::Window,
            "Popup" => Base::Popup,
            "Timer" => Base::Timer,
            "Down" => Base::Down,
            "Across" => Base::Across,
            "PathStart" => Base::PathStart,
            "PathLine" => Base::PathLine,
            "PathArc" => Base::PathArc,
            _ => return None,
        })
    }

    pub fn is_layout(self) -> bool {
        matches!(self, Base::Down | Base::Across)
    }

    /// The type of one of its properties or callbacks.
    pub fn property(self, n: &str) -> Option<Type> {
        use Type::*;
        let call = |args: Vec<Type>, result: Type| Some(Callback(Rc::new(Signature { args, result })));
        let own = match (self, n) {
            (Base::Box, "background" | "border-color") => Brush,
            (
                Base::Box | Base::Clip,
                "border-width"
                | "roundness"
                | "radius-top-left"
                | "radius-top-right"
                | "radius-bottom-left"
                | "radius-bottom-right",
            ) => Length,
            (Base::Clip, "for-hiding") => Bool,
            // The content of a Mover is where these say.
            (Base::Content, _) => return None,
            (Base::Text, "overflow") => Enum(&OVERFLOW),
            (Base::Text | Base::Input, "text" | "font-family") => String,
            (Base::Text | Base::Input, "color") => Brush,
            (Base::Text | Base::Input, "font-size" | "letter-spacing") => Length,
            (Base::Text | Base::Input, "font-weight") => Int,
            (Base::Text | Base::Input, "line-height") => Float,
            (Base::Text | Base::Input, "align-across") => Enum(&TEXT_H),
            (Base::Text | Base::Input, "align-down") => Enum(&TEXT_V),
            (Base::Text | Base::Input, "wrap") => Enum(&WRAP),
            (Base::Input, "selected-background" | "selected-color") => Color,
            (Base::Input, "caret-width") => Length,
            (Base::Input, "enabled" | "one-line" | "read-only" | "has-keys") => Bool,
            (Base::Input, "accepted" | "edited") => return call(vec![], Void),
            (Base::Input | Base::Keys, "key-typed") => {
                return call(vec![structure("KeyPress")], Enum(&EVENT_RESULT));
            }
            (Base::Keys, "enabled" | "click-focuses" | "tab-focuses" | "has-keys") => Bool,
            (Base::Image, "source") => Image,
            (Base::Image, "recolor") => Brush,
            (Base::Image, "fitting") => Enum(&FITTING),
            (Base::Image, "sampling") => Enum(&RENDERING),
            (Base::Path, "drawing") => String,
            (Base::Path, "elements") => Path,
            (Base::Path, "fill" | "stroke") => Brush,
            (Base::Path, "stroke-width") => Length,
            (Base::Path, "stroke-ends") => Enum(&LINE_CAP),
            (Base::Path, "stroke-corners") => Enum(&LINE_JOIN),
            (Base::Path, "fit") => Enum(&FITTING),
            (Base::Path, "longest-corner" | "view-x" | "view-y" | "view-width" | "view-height") => Float,
            (Base::Path, "soft-edges") => Bool,
            (Base::PathStart | Base::PathLine | Base::PathArc, "x" | "y") => Float,
            (Base::PathArc, "radius-x" | "radius-y" | "x-rotation") => Float,
            (Base::PathArc, "large-arc" | "sweep") => Bool,
            (Base::PathStart | Base::PathLine | Base::PathArc, _) => return None,
            (Base::Touch, "enabled" | "under-mouse" | "pressed") => Bool,
            (Base::Touch, "mouse-x" | "mouse-y" | "pressed-x" | "pressed-y") => Length,
            (Base::Touch, "cursor") => Enum(&CURSOR),
            (Base::Touch, "clicked" | "clicked-twice" | "moved") => return call(vec![], Void),
            (Base::Touch, "mouse") => return call(vec![structure("MouseEvent")], Void),
            (Base::Touch, "wheeled") => {
                return call(vec![structure("WheelEvent")], Enum(&EVENT_RESULT));
            }
            (Base::Mover, "content-x" | "content-y" | "content-width" | "content-height") => Length,
            (Base::Window, "background") => Brush,
            (Base::Window, "title" | "base-font-family") => String,
            (Base::Window, "icon") => Image,
            (Base::Window, "frameless" | "above-all") => Bool,
            (Base::Window, "base-font-size") => Length,
            (Base::Window, "base-font-weight") => Int,
            (Base::Popup, "closes") => Enum(&CLOSE_POLICY),
            (Base::Popup, "is-shown") => Bool,
            (Base::Timer, "interval") => Duration,
            (Base::Timer, "running") => Bool,
            (Base::Timer, "triggered") => return call(vec![], Void),
            (Base::Timer | Base::Global | Base::Repeater, _) => return None,
            (Base::Down | Base::Across, "align") => Enum(&ALIGNMENT),
            (Base::Down | Base::Across, "spacing") => Length,
            (_, "x" | "y" | "width" | "height") => Length,
            (_, "min-width" | "min-height" | "max-width" | "max-height" | "wanted-width" | "wanted-height") => Length,
            (_, "padding" | "padding-left" | "padding-right" | "padding-top" | "padding-bottom") => Length,
            (_, "grow-across" | "grow-down" | "opacity") => Float,
            (_, "visible" | "clip") => Bool,
            (_, "turn") => Angle,
            (_, "scale-x" | "scale-y") => Float,
            (_, "turn-around" | "window-position") => structure("Point"),
            // Kept by the compiler: see `lower`.
            (_, "room-h" | "room-v" | "own-room-h" | "own-room-v") => Room,
            (Base::Window | Base::Popup, "fixed-width" | "fixed-height") => Length,
            (_, "places") => Places,
            _ => return None,
        };
        Some(own)
    }

    /// Whether the engine, not the design, gives it its value.
    pub fn given_by_engine(self, n: &str) -> bool {
        matches!(
            (self, n),
            (Base::Touch, "under-mouse" | "pressed" | "mouse-x" | "mouse-y" | "pressed-x" | "pressed-y")
                | (Base::Input, "text" | "has-keys")
                | (Base::Keys, "has-keys")
                | (Base::Mover, "content-x" | "content-y")
                | (Base::Window | Base::Popup, "width" | "height")
                | (Base::Popup, "is-shown")
        )
    }

    /// Its own sizes when nothing inside asks for others.
    pub fn is_constant(self) -> bool {
        !matches!(self, Base::Text | Base::Image | Base::Input | Base::Window | Base::Popup | Base::Down | Base::Across)
    }

    /// Takes its parent's size when it is not told one.
    pub fn expands(self) -> bool {
        !matches!(self, Base::Text | Base::Image)
    }
}

/// The text a `Key.` name stands for.
pub fn key(n: &str) -> Option<char> {
    const KEYS: &[(&str, char)] = &[
        ("Backspace", '\u{8}'),
        ("Tab", '\t'),
        ("Return", '\n'),
        ("Escape", '\u{1b}'),
        ("Backtab", '\u{19}'),
        ("Delete", '\u{7f}'),
        ("Shift", '\u{10}'),
        ("Control", '\u{11}'),
        ("Alt", '\u{12}'),
        ("AltGr", '\u{13}'),
        ("CapsLock", '\u{14}'),
        ("Meta", '\u{17}'),
        ("Space", ' '),
        ("Up", '\u{F700}'),
        ("Low", '\u{F701}'),
        ("Left", '\u{F702}'),
        ("Right", '\u{F703}'),
        ("Insert", '\u{F727}'),
        ("Home", '\u{F729}'),
        ("End", '\u{F72B}'),
        ("PageUp", '\u{F72C}'),
        ("PageDown", '\u{F72D}'),
    ];
    if let Some(k) = KEYS.iter().find(|k| k.0 == n) {
        return Some(k.1);
    }
    let f: u32 = n.strip_prefix('F')?.parse().ok()?;
    (1..=24).contains(&f).then(|| char::from_u32(0xF703 + f)).flatten()
}

pub fn color(n: &str) -> Option<u32> {
    Some(match n {
        "transparent" => 0,
        "black" => 0xff00_0000,
        "white" => 0xffff_ffff,
        _ => return None,
    })
}

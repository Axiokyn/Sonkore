//! What the interface file holds. This module is shared: sonkore-gui-build
//! writes it while building and sonkore-gui reads it while running.
//!
//! Everything is a list of 32-bit words. Expressions are a prefix code (see
//! [`op`]); each one starts with a word that says how many locals it needs.

/// Something that can be written as words and read back.
pub trait Words: Sized {
    fn put(&self, out: &mut Vec<u32>);
    fn get(r: &mut Reader) -> Self;
}

pub struct Reader<'a> {
    pub words: &'a [u32],
    pub at: usize,
}

impl Reader<'_> {
    pub fn next(&mut self) -> u32 {
        let w = self.words[self.at];
        self.at += 1;
        w
    }
}

impl Words for u32 {
    fn put(&self, out: &mut Vec<u32>) {
        out.push(*self);
    }
    fn get(r: &mut Reader) -> Self {
        r.next()
    }
}

impl Words for f64 {
    fn put(&self, out: &mut Vec<u32>) {
        let b = self.to_bits();
        out.push(b as u32);
        out.push((b >> 32) as u32);
    }
    fn get(r: &mut Reader) -> Self {
        let low = r.next() as u64;
        f64::from_bits(low | (r.next() as u64) << 32)
    }
}

impl Words for String {
    fn put(&self, out: &mut Vec<u32>) {
        out.push(self.len() as u32);
        for c in self.as_bytes().chunks(4) {
            let mut b = [0u8; 4];
            b[..c.len()].copy_from_slice(c);
            out.push(u32::from_le_bytes(b));
        }
    }
    fn get(r: &mut Reader) -> Self {
        let len = r.next() as usize;
        let mut bytes = Vec::with_capacity(len + 3);
        for _ in 0..len.div_ceil(4) {
            bytes.extend_from_slice(&r.next().to_le_bytes());
        }
        bytes.truncate(len);
        String::from_utf8(bytes).unwrap_or_default()
    }
}

impl<T: Words> Words for Vec<T> {
    fn put(&self, out: &mut Vec<u32>) {
        out.push(self.len() as u32);
        self.iter().for_each(|x| x.put(out));
    }
    fn get(r: &mut Reader) -> Self {
        let n = r.next();
        (0..n).map(|_| T::get(r)).collect()
    }
}

impl<T: Words> Words for Option<T> {
    fn put(&self, out: &mut Vec<u32>) {
        out.push(self.is_some() as u32);
        if let Some(x) = self {
            x.put(out);
        }
    }
    fn get(r: &mut Reader) -> Self {
        (r.next() != 0).then(|| T::get(r))
    }
}

impl<A: Words, B: Words> Words for (A, B) {
    fn put(&self, out: &mut Vec<u32>) {
        self.0.put(out);
        self.1.put(out);
    }
    fn get(r: &mut Reader) -> Self {
        let a = A::get(r);
        (a, B::get(r))
    }
}

macro_rules! words {
    ($($(#[$m:meta])* pub struct $name:ident { $($(#[$fm:meta])* pub $f:ident: $t:ty,)* })*) => {$(
        $(#[$m])*
        #[derive(Clone, Debug, Default)]
        pub struct $name { $($(#[$fm])* pub $f: $t,)* }
        impl Words for $name {
            fn put(&self, out: &mut Vec<u32>) { $(self.$f.put(out);)* }
            fn get(r: &mut Reader) -> Self { $(let $f = <$t>::get(r);)* Self { $($f),* } }
        }
    )*};
}

/// "No code", "no slot": nothing there.
pub const NONE: u32 = u32::MAX;
/// See TreeDef::inits.
pub const WATCH: u32 = u32::MAX;
pub const TIMERS: u32 = u32::MAX - 1;

/// What says how a value goes to another one: its fields, in their order.
pub const MOTION: [&str; 2] = ["curve", "duration"];

words! {
    /// The whole interface. The trees come after it, one by one: a tree is
    /// read the first time it is needed.
    pub struct Unit {
        pub numbers: Vec<f64>,
        pub strings: Vec<String>,
        /// LayoutInfo constants: six numbers each (f32 bits).
        pub rooms: Vec<u32>,
        pub code: Vec<u32>,
        pub globals: Vec<GlobalDef>,
        /// The tree of each window.
        pub windows: Vec<u32>,
        /// Where each tree starts, in words, after the unit.
        pub trees: Vec<u32>,
        /// Language names and their decimal separators; the first is the original.
        pub languages: Vec<(String, u32)>,
        /// Each text in every language (none: the original).
        pub texts: Vec<Vec<Option<String>>>,
        /// Pictures: file extension and resource.
        pub images: Vec<(String, u32)>,
        /// Fonts: their resources.
        pub fonts: Vec<u32>,
    }

    /// A global: slots without elements.
    pub struct GlobalDef {
        pub name: String,
        pub slots: Vec<SlotDef>,
        pub anims: Vec<(u32, u32)>,
        /// slot, code
        pub changes: Vec<(u32, u32)>,
    }

    /// What a slot (a property, a callback) starts with.
    pub struct SlotDef {
        /// kind | flags << 4 | instance << 8
        pub head: u32,
        /// The code of its binding or of its first value; NONE: the kind's own.
        pub code: u32,
    }

    /// A tree of elements: a window, a popup, or what a `for`/`if` repeats.
    pub struct TreeDef {
        pub name: String,
        pub insts: Vec<InstDef>,
        pub slots: Vec<SlotDef>,
        /// slot, code of its animation
        pub anims: Vec<(u32, u32)>,
        /// The elements, parents before children.
        pub nodes: Vec<NodeDef>,
        /// The slot of each property of each item (see NodeDef::props).
        pub props: Vec<u32>,
        /// The node of each item.
        pub items: Vec<u32>,
        pub reps: Vec<RepDef>,
        pub popups: Vec<PopupDef>,
        pub timers: Vec<TimerDef>,
        /// Code that runs once the tree exists: instance and code; or WATCH and
        /// one of `changes`, or TIMERS and an instance.
        pub inits: Vec<(u32, u32)>,
        pub changes: Vec<ChangeDef>,
        /// Properties that are one: slot, and the other's reference.
        pub links: Vec<LinkDef>,
        pub access: Vec<AccessDef>,
        /// Slots with the room the root asks for.
        pub room_h: u32,
        pub room_v: u32,
        /// Code: the vertical one for the width it is given.
        pub tall_at: u32,
    }

    /// A component inside a tree: where its things start.
    pub struct InstDef {
        pub slots: u32,
        pub items: u32,
        pub reps: u32,
        pub popups: u32,
    }

    pub struct NodeDef {
        /// Item class, or REPEATER.
        pub class: u32,
        pub parent: u32,
        /// The node after this one's children.
        pub end: u32,
        /// Items: the slot with its geometry (NONE: empty). Repeaters: their number.
        pub geom: u32,
        /// Items: where its properties start in TreeDef::props.
        pub props: u32,
        /// Some accessible property is set here.
        pub accessible: u32,
    }

    pub struct RepDef {
        pub inst: u32,
        pub tree: u32,
        pub model: u32,
        /// Slots of the repeated tree; NONE for `if`.
        pub index: u32,
        pub data: u32,
        /// Slot of this tree that changes when the instances do.
        pub gen_slot: u32,
        pub list: Option<ListDef>,
    }

    /// A LongList: slots of this tree, and of the row's.
    pub struct ListDef {
        pub content_y: u32,
        pub content_height: u32,
        pub content_width: u32,
        pub height: u32,
        pub width: u32,
        pub row_y: u32,
        pub row_height: u32,
    }

    pub struct PopupDef {
        pub inst: u32,
        pub tree: u32,
        /// Runs in the popup.
        pub position: u32,
    }

    pub struct TimerDef {
        pub inst: u32,
        pub interval: u32,
        pub running: u32,
        pub triggered: u32,
    }

    pub struct ChangeDef {
        pub inst: u32,
        /// A reference (see [`op`]), relative to the instance.
        pub level: u32,
        pub slot: u32,
        pub code: u32,
    }

    pub struct LinkDef {
        pub slot: u32,
        pub inst: u32,
        pub level: u32,
        pub target: u32,
    }

    pub struct AccessDef {
        pub node: u32,
        pub what: String,
        pub inst: u32,
        pub code: u32,
    }
}

impl SlotDef {
    pub fn kind(&self) -> u32 {
        self.head & 15
    }
    pub fn has(&self, flag: u32) -> bool {
        self.head & flag != 0
    }
    pub fn inst(&self) -> u32 {
        self.head >> 8
    }
}

/// Kinds of slot: which value it has when nothing sets it.
pub mod kind {
    pub const NUM: u32 = 0;
    pub const BOOL: u32 = 1;
    pub const STR: u32 = 2;
    /// Colours and brushes.
    pub const COLOR: u32 = 3;
    pub const IMAGE: u32 = 4;
    pub const ROOM: u32 = 5;
    pub const MODEL: u32 = 6;
    pub const PLACES: u32 = 7;
    pub const RECT: u32 = 8;
    pub const CALLBACK: u32 = 9;
    pub const PATH: u32 = 10;
    /// The code gives the first value (structures).
    pub const OTHER: u32 = 11;
    /// A counter of the repeater's changes.
    pub const GEN: u32 = 12;
}

/// Flags of SlotDef::head.
pub mod slot {
    /// The code is a binding.
    pub const BOUND: u32 = 1 << 4;
    /// Never changes after its first value.
    pub const CONST: u32 = 1 << 5;
    /// The binding is animated (see TreeDef::anims).
    pub const ANIMATED: u32 = 1 << 6;
}

/// A node that is a `for`/`if`, not an item.
pub const REPEATER: u32 = 255;

/// Item classes with the properties the runtime knows of each.
pub const CLASSES: &[(&str, &[&str])] = &[
    ("Empty", &[]),
    ("Box", &["background"]),
    ("Edged", &["background", "border-color", "border-width", "roundness"]),
    (
        "Corners",
        &[
            "background",
            "border-color",
            "border-width",
            "roundness",
            "radius-top-left",
            "radius-top-right",
            "radius-bottom-right",
            "radius-bottom-left",
        ],
    ),
    (
        "Clip",
        &[
            "clip",
            "for-hiding",
            "border-width",
            "radius-top-left",
            "radius-top-right",
            "radius-bottom-right",
            "radius-bottom-left",
        ],
    ),
    ("Opacity", &["opacity"]),
    ("Transform", &["turn", "scale-x", "scale-y", "turn-around"]),
    ("Text", TEXT),
    ("Image", &["source", "recolor", "fitting", "sampling", "width", "height"]),
    (
        "Path",
        &[
            "elements",
            "fill",
            "fit",
            "stroke",
            "stroke-width",
            "stroke-ends",
            "stroke-corners",
            "longest-corner",
            "view-x",
            "view-y",
            "view-width",
            "view-height",
            "soft-edges",
        ],
    ),
    ("Mover", &["content-x", "content-y", "content-width", "content-height"]),
    ("Keys", &["enabled", "click-focuses", "tab-focuses", "has-keys", "key-typed"]),
    (
        "Input",
        &[
            "text",
            "color",
            "font-family",
            "font-size",
            "font-weight",
            "align-across",
            "align-down",
            "line-height",
            "enabled",
            "read-only",
            "one-line",
            "has-keys",
            "selected-background",
            "selected-color",
            "caret-width",
            "width",
            "height",
            "accepted",
            "edited",
            "key-typed",
        ],
    ),
    (
        "Touch",
        &[
            "enabled",
            "under-mouse",
            "pressed",
            "mouse-x",
            "mouse-y",
            "pressed-x",
            "pressed-y",
            "cursor",
            "clicked",
            "clicked-twice",
            "moved",
            "mouse",
            "wheeled",
        ],
    ),
    (
        "Window",
        &[
            "width",
            "height",
            "background",
            "title",
            "icon",
            "frameless",
            "above-all",
            "base-font-family",
            "base-font-size",
            "base-font-weight",
        ],
    ),
];

const TEXT: &[&str] = &[
    "text",
    "color",
    "font-size",
    "font-weight",
    "font-family",
    "align-across",
    "align-down",
    "width",
    "height",
    "letter-spacing",
    "line-height",
    "overflow",
    "wrap",
];

/// The number of each class and of each property in its class.
pub mod item {
    pub const EMPTY: u32 = 0;
    pub const RECTANGLE: u32 = 1;
    pub const BASIC: u32 = 2;
    pub const BORDER: u32 = 3;
    pub const CLIP: u32 = 4;
    pub const OPACITY: u32 = 5;
    pub const TRANSFORM: u32 = 6;
    pub const TEXT: u32 = 7;
    pub const IMAGE: u32 = 8;
    pub const PATH: u32 = 9;
    pub const MOVER: u32 = 10;
    pub const LISTENER: u32 = 11;
    pub const FIELD: u32 = 12;
    pub const TOUCH: u32 = 13;
    pub const WINDOW: u32 = 14;

    pub mod rect {
        pub const BACKGROUND: u32 = 0;
        pub const BORDER_COLOR: u32 = 1;
        pub const BORDER_WIDTH: u32 = 2;
        pub const BORDER_RADIUS: u32 = 3;
        /// Then top right, bottom right, bottom left.
        pub const TOP_LEFT: u32 = 4;
    }
    pub mod clip {
        pub const CLIP: u32 = 0;
        pub const VISIBILITY: u32 = 1;
        pub const BORDER_WIDTH: u32 = 2;
        pub const TOP_LEFT: u32 = 3;
    }
    pub mod transform {
        pub const ROTATION: u32 = 0;
        pub const SCALE_X: u32 = 1;
        pub const SCALE_Y: u32 = 2;
        pub const ORIGIN: u32 = 3;
    }
    pub mod text {
        pub const TEXT: u32 = 0;
        pub const COLOR: u32 = 1;
        pub const FONT_SIZE: u32 = 2;
        pub const FONT_WEIGHT: u32 = 3;
        pub const FONT_FAMILY: u32 = 4;
        pub const HALIGN: u32 = 5;
        pub const VALIGN: u32 = 6;
        pub const WIDTH: u32 = 7;
        pub const HEIGHT: u32 = 8;
        pub const LETTER_SPACING: u32 = 9;
        pub const LINE_HEIGHT: u32 = 10;
        pub const OVERFLOW: u32 = 11;
        pub const WRAP: u32 = 12;
    }
    pub mod image {
        pub const SOURCE: u32 = 0;
        pub const RECOLOR: u32 = 1;
        pub const FIT: u32 = 2;
        pub const RENDERING: u32 = 3;
        pub const WIDTH: u32 = 4;
        pub const HEIGHT: u32 = 5;
    }
    pub mod path {
        pub const ELEMENTS: u32 = 0;
        pub const FILL: u32 = 1;
        pub const FIT: u32 = 2;
        pub const STROKE: u32 = 3;
        pub const STROKE_WIDTH: u32 = 4;
        pub const CAP: u32 = 5;
        pub const JOIN: u32 = 6;
        pub const MITER: u32 = 7;
        pub const VX: u32 = 8;
        pub const VY: u32 = 9;
        pub const VW: u32 = 10;
        pub const VH: u32 = 11;
        pub const ANTI_ALIAS: u32 = 12;
    }
    pub mod mover {
        pub const X: u32 = 0;
        pub const Y: u32 = 1;
        pub const WIDTH: u32 = 2;
        pub const HEIGHT: u32 = 3;
    }
    pub mod focus {
        pub const ENABLED: u32 = 0;
        pub const ON_CLICK: u32 = 1;
        pub const ON_TAB: u32 = 2;
        pub const HAS_KEYS: u32 = 3;
        pub const KEY_TYPED: u32 = 4;
    }
    pub mod input {
        pub const TEXT: u32 = 0;
        pub const COLOR: u32 = 1;
        pub const FONT_FAMILY: u32 = 2;
        pub const FONT_SIZE: u32 = 3;
        pub const FONT_WEIGHT: u32 = 4;
        pub const HALIGN: u32 = 5;
        pub const VALIGN: u32 = 6;
        pub const LINE_HEIGHT: u32 = 7;
        pub const ENABLED: u32 = 8;
        pub const READ_ONLY: u32 = 9;
        pub const SINGLE_LINE: u32 = 10;
        pub const HAS_KEYS: u32 = 11;
        pub const SEL_BACKGROUND: u32 = 12;
        pub const SEL_FOREGROUND: u32 = 13;
        pub const CURSOR_WIDTH: u32 = 14;
        pub const WIDTH: u32 = 15;
        pub const HEIGHT: u32 = 16;
        pub const ACCEPTED: u32 = 17;
        pub const EDITED: u32 = 18;
        pub const KEY_TYPED: u32 = 19;
    }
    pub mod touch {
        pub const ENABLED: u32 = 0;
        pub const UNDER_MOUSE: u32 = 1;
        pub const PRESSED: u32 = 2;
        pub const MOUSE_X: u32 = 3;
        pub const MOUSE_Y: u32 = 4;
        pub const PRESSED_X: u32 = 5;
        pub const PRESSED_Y: u32 = 6;
        pub const CURSOR: u32 = 7;
        pub const CLICKED: u32 = 8;
        pub const CLICKED_TWICE: u32 = 9;
        pub const MOVED: u32 = 10;
        pub const MOUSE: u32 = 11;
        pub const WHEELED: u32 = 12;
    }
    pub mod window {
        pub const WIDTH: u32 = 0;
        pub const HEIGHT: u32 = 1;
        pub const BACKGROUND: u32 = 2;
        pub const TITLE: u32 = 3;
        pub const ICON: u32 = 4;
        pub const NO_FRAME: u32 = 5;
        pub const ON_TOP: u32 = 6;
        pub const FONT_FAMILY: u32 = 7;
        pub const FONT_SIZE: u32 = 8;
        pub const FONT_WEIGHT: u32 = 9;
    }
}

/// The code. A word is `op | a << 8`; what each one takes is next to it:
/// `(...)` are expressions that follow, `[...]` extra words.
///
/// A reference to a property or callback is two words: the level (0: this
/// tree, n: n parents up, GLOBAL | number: a global) and the slot.
pub mod op {
    pub const GLOBAL: u32 = 0x100;

    /// numbers[a]
    pub const NUM: u32 = 0;
    /// a, signed
    pub const INT: u32 = 1;
    pub const BOOL: u32 = 2;
    pub const STR: u32 = 3;
    /// [argb]
    pub const COLOR: u32 = 4;
    /// Slot a of this instance.
    pub const GET: u32 = 5;
    /// Slot a [level]
    pub const GET_UP: u32 = 6;
    pub const ARG: u32 = 7;
    pub const LOCAL: u32 = 8;
    /// (value)
    pub const SET_LOCAL: u32 = 9;
    /// Field a of (structure)
    pub const FIELD: u32 = 10;
    /// (array) (index); a: the code of the value when there is none
    pub const INDEX: u32 = 11;
    /// a expressions; the last one is the value
    pub const BLOCK: u32 = 12;
    /// a: words of the first branch [words of the second] (condition) (then) (else)
    pub const IF: u32 = 13;
    /// a: words of the second (first) (second)
    pub const AND: u32 = 14;
    pub const OR: u32 = 15;
    pub const NOT: u32 = 16;
    pub const NEG: u32 = 17;
    pub const ADD: u32 = 18;
    pub const SUB: u32 = 19;
    pub const MUL: u32 = 20;
    pub const DIV: u32 = 21;
    pub const EQ: u32 = 22;
    pub const NE: u32 = 23;
    pub const LT: u32 = 24;
    pub const GT: u32 = 25;
    pub const LE: u32 = 26;
    pub const GE: u32 = 27;
    /// Equality of anything that is not a number.
    pub const SAME: u32 = 28;
    pub const DIFFERENT: u32 = 29;
    pub const CONCAT: u32 = 30;
    /// To a 32-bit float / integer.
    pub const F32: u32 = 31;
    pub const I32: u32 = 32;
    pub const NUM_TO_STR: u32 = 33;
    pub const NUM_TO_MODEL: u32 = 34;
    pub const BRUSH_TO_COLOR: u32 = 35;
    /// a: 0 floats, 1 integers
    pub const MIN: u32 = 36;
    pub const MAX: u32 = 37;
    /// a arguments [level] [instance] [code] (arguments)
    pub const CALL: u32 = 38;
    /// a arguments [level] [slot] (arguments)
    pub const CALLBACK: u32 = 39;
    /// [level] [slot] (value)
    pub const SET: u32 = 40;
    /// [level] [slot] (animation) (value)
    pub const SET_ANIMATED: u32 = 41;
    /// a fields
    pub const STRUCT: u32 = 42;
    /// (least) (wanted) (most) (grow)
    pub const ROOM: u32 = 43;
    /// rooms[a]
    pub const ROOM_CONST: u32 = 44;
    pub const ROOM_FIELD: u32 = 45;
    /// (height) (width) (x) (y)
    pub const RECT: u32 = 46;
    /// a values
    pub const MODEL: u32 = 47;
    /// Part a of what a layout places [level] [slot]
    pub const PLACED: u32 = 48;
    /// The same in a row of a repeater [level] [slot] (row)
    pub const PLACED_ROW: u32 = 49;
    /// (alignment) (spacing) (begin) (end) cells
    pub const ROOM_ALONG: u32 = 50;
    /// (begin) (end) cells
    pub const ROOM_ACROSS: u32 = 51;
    /// (alignment) (size) (spacing) (begin) (end) cells
    pub const SHARE: u32 = 52;
    /// Like SHARE, then (begin) (end) [local] [n] and each cell as in cells
    pub const ROOM_MEASURED: u32 = 53;
    /// texts[a] [n] (arguments)
    pub const TEXT: u32 = 54;
    /// images[a - 1]; 0: none
    pub const IMAGE: u32 = 55;
    /// a stops (angle) and (colour) (position) each
    pub const LINEAR: u32 = 56;
    /// a stops (x) (y) (radius) and (colour) (position) each
    pub const RADIAL: u32 = 57;
    /// a elements: [kind] and its numbers
    pub const PATH: u32 = 59;
    /// Function a (see `func`)
    pub const FUNC: u32 = 60;
    pub const VOID: u32 = 61;
    /// Field a of slot [level] [slot], without copying the structure
    pub const GET_FIELD: u32 = 62;
    /// Field a of the room in [level] [slot]
    pub const GET_ROOM_FIELD: u32 = 63;
    /// The room that suits both.
    pub const MERGE: u32 = 64;
    /// The path an SVG-like (text) describes.
    pub const TEXT_TO_PATH: u32 = 65;
    /// a names [their strings] (value): the name of an enumeration's value.
    pub const NAME: u32 = 66;
}

/// What a layout has inside: a word `vertical | wide << 1 | n << 8`, (how wide
/// it is) if that matters, and each cell: [0] (room) or
/// [1 | repeater << 1].
pub mod cells {
    pub const VERTICAL: u32 = 1;
    pub const CROSS: u32 = 2;
}

/// Functions of op::FUNC and what follows.
pub mod func {
    pub const ROUND: u32 = 0;
    pub const FLOOR: u32 = 1;
    pub const CEIL: u32 = 2;
    pub const ABS: u32 = 3;
    pub const MOD: u32 = 4;
    pub const POW: u32 = 5;
    pub const SIN: u32 = 6;
    pub const COS: u32 = 7;
    /// Items are [level] [item].
    pub const OWN_ROOM_H: u32 = 8;
    pub const OWN_ROOM_V: u32 = 9;
    pub const ARRAY_LENGTH: u32 = 10;
    pub const WITH_OPACITY: u32 = 11;
    pub const DEEPER: u32 = 12;
    pub const LIGHTER: u32 = 13;
    pub const MIX: u32 = 14;
    pub const FADED: u32 = 15;
    pub const RGBA: u32 = 16;
    pub const SCALE_FACTOR: u32 = 17;
    pub const WINDOW_POSITION: u32 = 18;
    /// [level] [popup] [level] [anchor item] [level] [slot is open] (close policy)
    pub const SHOW_POPUP: u32 = 19;
    /// [level] [popup]
    pub const CLOSE_POPUP: u32 = 20;
    pub const IMAGE_SIZE: u32 = 21;
    /// Those of the instance it runs in.
    pub const UPDATE_TIMERS: u32 = 22;
    pub const SET_FOCUS: u32 = 23;
    pub const UNFOCUS: u32 = 24;
    pub const IN_CAPITALS: u32 = 25;
    pub const AS_NUMBER: u32 = 26;
    pub const IS_NUMBER: u32 = 27;
    pub const BLANK: u32 = 28;
    pub const LETTERS: u32 = 29;
    pub const WITH_DECIMALS: u32 = 30;
    pub const TIME_NOW: u32 = 31;
    pub const SELECT: u32 = 32;
    pub const SELECT_ALL: u32 = 33;
    pub const LETTER_SIZES: u32 = 34;
    pub const COLOR_SCHEME: u32 = 35;
    pub const REDUCED_MOTION: u32 = 36;
}

/// Elements of op::PATH and how many numbers each has.
pub mod path {
    /// x y
    pub const MOVE: u32 = 0;
    /// x y
    pub const LINE: u32 = 1;
    /// large-arc radius-x radius-y sweep x x-rotation y
    pub const ARC: u32 = 2;
    /// control-x control-y x y
    pub const QUADRATIC: u32 = 3;
    /// control-1-x control-1-y control-2-x control-2-y x y
    pub const CUBIC: u32 = 4;
    pub const CLOSE: u32 = 5;
}

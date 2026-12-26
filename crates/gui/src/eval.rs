//! Runs the code of the interface.

use crate::defs::{cells, func, op, path as shape};
use crate::graph::{self, Node};
use crate::layout::{self, Align, Line};
use crate::model;
use crate::tree::Tree;
use crate::unit::{self, unit};
use crate::value::{Brush, Color, Gradient, Room, Shape, fixed_text, number_text, parse_number};
use crate::value::{SharedText, Stop, Value};
use std::rc::Rc;

/// Runs the code at `code` as seen from an instance of a tree.
pub fn run(tree: &Rc<Tree>, inst: u32, code: u32, args: &[Value]) -> Value {
    if code == crate::defs::NONE {
        return Value::Void;
    }
    let words = &unit().code[..];
    let n = words[code as usize] as usize;
    let mut vm = Vm {
        code: words,
        at: code as usize + 1,
        base: tree.base + tree.def.insts[inst as usize].slots,
        tree,
        inst,
        args,
        locals: vec![Value::Void; n],
    };
    vm.eval()
}

struct Vm<'a> {
    code: &'static [u32],
    at: usize,
    tree: &'a Rc<Tree>,
    inst: u32,
    base: Node,
    args: &'a [Value],
    locals: Vec<Value>,
}

fn n(x: f64) -> Value {
    Value::Num(x)
}

/// Two numbers of the design are the same.
fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

/// Of the same kind, or one that nobody has set and the first of its kind.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Void, x) | (x, Value::Void) => match x {
            Value::Void => true,
            Value::Num(n) => *n == 0.0,
            Value::Bool(b) => !b,
            Value::Str(s) => s.is_empty(),
            Value::Color(c) => *c == Color::default(),
            Value::Struct(s) => s.iter().all(|x| same(x, &Value::Void)),
            Value::Image(i) => *i == Default::default(),
            _ => false,
        },
        (Value::Struct(a), Value::Struct(b)) => a.len() == b.len() && a.iter().zip(&**b).all(|(a, b)| same(a, b)),
        (a, b) => a == b,
    }
}

impl<'a> Vm<'a> {
    fn word(&mut self) -> u32 {
        self.at += 1;
        self.code[self.at - 1]
    }

    /// The property a level and a slot name.
    fn node(&self, level: u32, slot: u32) -> Node {
        if level == 0 {
            self.base + slot
        } else if level & op::GLOBAL != 0 {
            self.tree.globals[(level & 0xff) as usize] + slot
        } else {
            self.tree.ups[level as usize - 1].base + slot
        }
    }
    fn reference(&mut self) -> Node {
        let level = self.word();
        let slot = self.word();
        self.node(level, slot)
    }

    /// The tree and instance `inst` instances after the one at a level.
    fn scope(&self, level: u32, inst: u32) -> Option<(Rc<Tree>, u32)> {
        if level == 0 {
            Some((self.tree.clone(), self.inst + inst))
        } else if level & op::GLOBAL != 0 {
            Some((graph::owner(self.tree.globals[(level & 0xff) as usize])?, inst))
        } else {
            let up = &self.tree.ups[level as usize - 1];
            Some((up.tree.upgrade()?, up.inst + inst))
        }
    }

    /// The tree and node of an element: [level] [item].
    fn item(&mut self) -> Option<(Rc<Tree>, u32)> {
        let level = self.word();
        let item = self.word();
        let (tree, inst) = self.scope(level, 0)?;
        let node = tree.def.items[(tree.def.insts[inst as usize].items + item) as usize];
        Some((tree, node))
    }

    fn values(&mut self, n: u32) -> Vec<Value> {
        (0..n).map(|_| self.eval()).collect()
    }

    fn num(&mut self) -> f64 {
        let w = self.code[self.at];
        let a = w >> 8;
        match w & 255 {
            op::INT => {
                self.at += 1;
                (w as i32 >> 8) as f64
            }
            op::NUM => {
                self.at += 1;
                unit().numbers[a as usize]
            }
            op::GET => {
                self.at += 1;
                graph::num(self.base + a)
            }
            op::GET_UP => {
                self.at += 1;
                let level = self.word();
                graph::num(self.node(level, a))
            }
            op::NEG => {
                self.at += 1;
                -self.num()
            }
            op::ADD => {
                self.at += 1;
                self.num() + self.num()
            }
            op::SUB => {
                self.at += 1;
                self.num() - self.num()
            }
            op::MUL => {
                self.at += 1;
                self.num() * self.num()
            }
            op::DIV => {
                self.at += 1;
                self.num() / self.num()
            }
            op::F32 => {
                self.at += 1;
                self.num() as f32 as f64
            }
            op::I32 => {
                self.at += 1;
                let x = self.num();
                if a == 0 { x as i32 as f64 } else { x as i64 as f64 }
            }
            op::MIN | op::MAX => {
                self.at += 1;
                let (x, y) = (self.num(), self.num());
                if w & 255 == op::MIN { x.min(y) } else { x.max(y) }
            }
            op::IF => {
                self.at += 1;
                let other = self.word() as usize;
                if self.bool() {
                    let r = self.num();
                    self.at += other;
                    r
                } else {
                    self.at += a as usize;
                    self.num()
                }
            }
            _ => self.eval().num(),
        }
    }

    fn f32(&mut self) -> f32 {
        self.num() as f32
    }

    fn bool(&mut self) -> bool {
        let w = self.code[self.at];
        let a = w >> 8;
        match w & 255 {
            op::BOOL => {
                self.at += 1;
                a != 0
            }
            op::GET => {
                self.at += 1;
                graph::flag(self.base + a)
            }
            op::GET_UP => {
                self.at += 1;
                let level = self.word();
                graph::flag(self.node(level, a))
            }
            op::NOT => {
                self.at += 1;
                !self.bool()
            }
            op::AND => {
                self.at += 1;
                if self.bool() {
                    return self.bool();
                }
                self.at += a as usize;
                false
            }
            op::OR => {
                self.at += 1;
                if !self.bool() {
                    return self.bool();
                }
                self.at += a as usize;
                true
            }
            op::EQ => {
                self.at += 1;
                close(self.num(), self.num())
            }
            op::NE => {
                self.at += 1;
                !close(self.num(), self.num())
            }
            op::LT => {
                self.at += 1;
                self.num() < self.num()
            }
            op::GT => {
                self.at += 1;
                self.num() > self.num()
            }
            op::LE => {
                self.at += 1;
                self.num() <= self.num()
            }
            op::GE => {
                self.at += 1;
                self.num() >= self.num()
            }
            op::SAME | op::DIFFERENT => {
                self.at += 1;
                let (x, y) = (self.eval(), self.eval());
                same(&x, &y) == (w & 255 == op::SAME)
            }
            _ => self.eval().bool(),
        }
    }

    fn eval(&mut self) -> Value {
        let w = self.code[self.at];
        let a = w >> 8;
        match w & 255 {
            op::NUM
            | op::INT
            | op::NEG
            | op::ADD
            | op::SUB
            | op::MUL
            | op::DIV
            | op::F32
            | op::I32
            | op::MIN
            | op::MAX => return n(self.num()),
            op::BOOL
            | op::NOT
            | op::AND
            | op::OR
            | op::EQ
            | op::NE
            | op::LT
            | op::GT
            | op::LE
            | op::GE
            | op::SAME
            | op::DIFFERENT => return Value::Bool(self.bool()),
            _ => {}
        }
        self.at += 1;
        match w & 255 {
            op::STR => Value::Str(unit().strings[a as usize].clone()),
            op::COLOR => Value::Color(Color::from_bits(self.word())),
            op::GET => graph::get(self.base + a),
            op::GET_UP => {
                let level = self.word();
                graph::get(self.node(level, a))
            }
            op::ARG => self.args.get(a as usize).cloned().unwrap_or_default(),
            op::LOCAL => self.locals[a as usize].clone(),
            op::SET_LOCAL => {
                let v = self.eval();
                self.locals[a as usize] = v;
                Value::Void
            }
            op::FIELD => self.eval().field(a as usize),
            op::GET_FIELD => {
                let node = self.reference();
                graph::read(node, |v| v.field(a as usize))
            }
            op::INDEX => {
                let array = self.eval();
                let row = self.num() as i64 as usize;
                let value = match &array {
                    Value::Model(m) => {
                        m.tracker().depend_on_row(row);
                        m.row(row)
                    }
                    Value::Num(count) => (row < *count as usize).then(|| n(row as f64)),
                    _ => None,
                };
                value.unwrap_or_else(|| run(self.tree, self.inst, a, &[]))
            }
            op::BLOCK => {
                let mut v = Value::Void;
                for _ in 0..a {
                    v = self.eval();
                }
                v
            }
            op::IF => {
                let other = self.word() as usize;
                if self.bool() {
                    let v = self.eval();
                    self.at += other;
                    v
                } else {
                    self.at += a as usize;
                    self.eval()
                }
            }
            op::CONCAT => {
                let x = self.eval().str();
                let y = self.eval().str();
                if y.is_empty() {
                    return Value::Str(x);
                }
                let mut s = String::with_capacity(x.len() + y.len());
                s.push_str(&x);
                s.push_str(&y);
                Value::Str(s.into())
            }
            op::NUM_TO_STR => Value::Str(number_text(self.num(), unit::separator())),
            op::NUM_TO_MODEL => n((self.num() as i64).max(0) as f64),
            op::BRUSH_TO_COLOR => Value::Color(self.eval().color()),
            op::CALL => {
                let (level, inst, code) = (self.word(), self.word(), self.word());
                let args = self.values(a);
                match self.scope(level, inst) {
                    Some((t, i)) => run(&t, i, code, &args),
                    None => Value::Void,
                }
            }
            op::CALLBACK => {
                let node = self.reference();
                let args = self.values(a);
                crate::tree::call(node, &args)
            }
            op::SET => {
                let node = self.reference();
                let v = self.eval();
                graph::set(node, v);
                Value::Void
            }
            op::SET_ANIMATED => {
                let node = self.reference();
                let (level, inst, code) = (self.word(), self.word(), self.word());
                let v = self.eval();
                if let Some((t, i)) = self.scope(level, inst) {
                    let details = run(&t, i, code, &[]);
                    graph::set_animated(node, v, details);
                }
                Value::Void
            }
            op::STRUCT => Value::Struct((0..a).map(|_| self.eval()).collect()),
            op::ROOM => Value::Room(Room::of(std::array::from_fn(|_| self.f32()))),
            op::ROOM_CONST => {
                let at = a as usize * 4;
                Value::Room(Room::of(std::array::from_fn(|i| f32::from_bits(unit().rooms[at + i]))))
            }
            op::ROOM_FIELD => n(self.eval().room().part(a) as f64),
            op::GET_ROOM_FIELD => {
                let node = self.reference();
                n(graph::read(node, |v| v.room().part(a)) as f64)
            }
            op::MERGE => {
                let x = self.eval().room();
                Value::Room(x.both(&self.eval().room()))
            }
            op::RECT => {
                let (h, w, x, y) = (self.f32(), self.f32(), self.f32(), self.f32());
                Value::Rect([x, y, w, h])
            }
            op::MODEL => model::rows(self.values(a)),
            op::PLACED => {
                let node = self.reference();
                n(graph::read(node, |v| v.placed(a, 0)) as f64)
            }
            op::PLACED_ROW => {
                let node = self.reference();
                let row = self.num() as usize;
                n(graph::read(node, |v| v.placed(a, row)) as f64)
            }
            op::ROOM_ALONG => {
                let align = Align::numbered(self.num() as u32);
                let (spacing, ends) = (self.f32(), [self.f32(), self.f32()]);
                let line = Line { align, length: 0.0, spacing, ends };
                Value::Room(layout::along(&line, &self.cells().0))
            }
            op::ROOM_ACROSS => {
                let ends = [self.f32(), self.f32()];
                Value::Room(layout::across(&self.cells().0, ends))
            }
            op::SHARE => {
                let line = self.line();
                let (rooms, first) = self.cells();
                Value::Places(layout::place(&line, &rooms, first).into())
            }
            op::ROOM_MEASURED => {
                let line = self.line();
                let (rooms, first) = self.cells();
                let places = layout::place(&line, &rooms, first);
                let ends = [self.f32(), self.f32()];
                let (local, count) = (self.word() as usize, self.word());
                let mut tall = Vec::with_capacity(rooms.len());
                for _ in 0..count {
                    let w = self.word();
                    if w & 1 == 0 {
                        self.locals[local] = n(places.size(tall.len()) as f64);
                        tall.push(self.eval().room());
                    } else {
                        for t in self.rows(w >> 1) {
                            tall.push(t.map_or(Room::ANY, |t| t.tall_at(places.size(tall.len()))));
                        }
                    }
                }
                Value::Room(layout::across(&tall, ends))
            }
            op::TEXT => {
                let count = self.word();
                let args = self.values(count);
                Value::Str(unit::text(a as usize, &args))
            }
            op::IMAGE => Value::Image(if a == 0 { Default::default() } else { unit::image(a as usize - 1) }),
            op::LINEAR => {
                let angle = self.f32();
                self.gradient(Shape::Linear(angle), a)
            }
            op::RADIAL => {
                let shape = Shape::Circle(self.f32(), self.f32(), self.f32());
                self.gradient(shape, a)
            }
            op::PATH => {
                let mut path = crate::path::Builder::default();
                for _ in 0..a {
                    match self.word() {
                        shape::MOVE => path.start(self.f32(), self.f32()),
                        shape::LINE => path.line(self.f32(), self.f32()),
                        shape::ARC => {
                            let (large, rx, ry) = (self.bool(), self.f32(), self.f32());
                            let (sweep, x, turn, y) = (self.bool(), self.f32(), self.f32(), self.f32());
                            path.arc([rx, ry], turn, large, sweep, x, y)
                        }
                        shape::QUADRATIC => path.quadratic(std::array::from_fn(|_| self.f32())),
                        shape::CUBIC => path.cubic(std::array::from_fn(|_| self.f32())),
                        _ => path.close(),
                    }
                }
                Value::Path(path.build())
            }
            op::TEXT_TO_PATH => Value::Path(crate::path::Outline::parse(&self.eval().str())),
            op::NAME => {
                let names = self.at;
                self.at += a as usize;
                let v = self.num() as usize;
                Value::Str(unit().strings[self.code[names + v.min(a as usize - 1)] as usize].clone())
            }
            op::FUNC => self.function(a),
            _ => Value::Void,
        }
    }

    fn gradient(&mut self, shape: Shape, stops: u32) -> Value {
        let stops = (0..stops).map(|_| Stop { color: self.eval().color(), position: self.f32() }).collect();
        Brush::Gradient(Rc::new(Gradient { shape, stops })).into()
    }

    fn line(&mut self) -> Line {
        let align = Align::numbered(self.num() as u32);
        let (length, spacing) = (self.f32(), self.f32());
        Line { align, length, spacing, ends: [self.f32(), self.f32()] }
    }

    /// The trees a repeater has now; whoever asks depends on them.
    fn rows(&self, rep: u32) -> Vec<Option<Rc<Tree>>> {
        self.tree.rows(self.tree.def.insts[self.inst as usize].reps + rep)
    }

    /// The room each thing in a layout asks for, row by row, and where the
    /// ones of each thing of the design begin.
    fn cells(&mut self) -> (Vec<Room>, Vec<u32>) {
        let head = self.word();
        let vertical = head & cells::VERTICAL != 0;
        let wide = (head & cells::CROSS != 0).then(|| self.f32());
        let count = head as usize >> 8;
        let (mut rooms, mut first) = (Vec::with_capacity(count), Vec::with_capacity(count));
        for _ in 0..count {
            first.push(rooms.len() as u32);
            let w = self.word();
            if w == 0 {
                rooms.push(self.eval().room());
                continue;
            }
            rooms.extend(self.rows(w >> 1).into_iter().map(|t| match (t, wide) {
                (None, _) => Room::ANY,
                (Some(t), Some(w)) if vertical => t.tall_at(w),
                (Some(t), _) => t.room(vertical),
            }));
        }
        (rooms, first)
    }

    fn function(&mut self, f: u32) -> Value {
        match f {
            func::ROUND => n(self.f32().round() as i32 as f64),
            func::FLOOR => n(self.f32().floor() as i32 as f64),
            func::CEIL => n(self.f32().ceil() as i32 as f64),
            func::ABS => n(self.f32().abs() as f64),
            func::MOD => {
                let (x, y) = (self.f32(), self.f32());
                n(x.rem_euclid(y) as f64)
            }
            func::POW => {
                let (x, y) = (self.f32(), self.f32());
                n(x.powf(y) as f64)
            }
            func::SIN => n(self.f32().to_radians().sin() as f64),
            func::COS => n(self.f32().to_radians().cos() as f64),
            func::OWN_ROOM_H | func::OWN_ROOM_V => {
                let item = self.item();
                let across = self.f32();
                let room = item.map(|(t, i)| t.own_room(i, f == func::OWN_ROOM_V, across));
                Value::Room(room.unwrap_or_default())
            }
            func::ARRAY_LENGTH => match self.eval() {
                Value::Model(m) => {
                    m.tracker().depend_on_count();
                    n(m.count() as f64)
                }
                Value::Num(count) => n(count),
                _ => n(0.0),
            },
            func::WITH_OPACITY | func::DEEPER | func::LIGHTER | func::FADED => {
                let c = self.eval().brush();
                let x = self.f32();
                c.map(|c| match f {
                    func::WITH_OPACITY => c.with_opacity(x),
                    func::DEEPER => c.deeper(x),
                    func::LIGHTER => c.lighter(x),
                    _ => c.faded(x),
                })
                .into()
            }
            func::MIX => {
                let (x, y) = (self.eval().color(), self.eval().color());
                Value::Color(x.mix(y, self.f32()))
            }
            func::RGBA => {
                let c = self.eval().color();
                Value::structure([c.alpha(), c.blue(), c.green(), c.red()].map(|c| n(c as f64)))
            }
            func::SCALE_FACTOR => n(self.tree.window().map_or(1.0, |w| w.scale()) as f64),
            func::WINDOW_POSITION => {
                let [x, y] = self.item().map_or([0.0; 2], |(t, i)| {
                    let (at, own) = (t.absolute(i), t.geometry(i));
                    [at[0] + own[0], at[1] + own[1]]
                });
                Value::structure([n(x as f64), n(y as f64)])
            }
            func::SHOW_POPUP => {
                let (level, popup) = (self.word(), self.word());
                let anchor = self.item();
                let (level_open, slot) = (self.word(), self.word());
                let open = (slot != crate::defs::NONE).then(|| self.node(level_open, slot));
                let policy = self.num() as u32;
                if let (Some((t, inst)), Some(anchor)) = (self.scope(level, 0), anchor) {
                    let popup = t.def.insts[inst as usize].popups + popup;
                    crate::window::show_popup(&t, popup, anchor, open, policy);
                }
                Value::Void
            }
            func::CLOSE_POPUP => {
                let (level, popup) = (self.word(), self.word());
                if let Some((t, inst)) = self.scope(level, 0) {
                    let popup = t.def.insts[inst as usize].popups + popup;
                    crate::window::close_popup(&t, popup);
                }
                Value::Void
            }
            func::IMAGE_SIZE => {
                let [w, h] = self.eval().image().dims();
                Value::structure([n(h as f64), n(w as f64)])
            }
            func::UPDATE_TIMERS => {
                self.tree.update_timers(self.inst);
                Value::Void
            }
            func::SET_FOCUS | func::UNFOCUS => {
                if let Some((t, i)) = self.item() {
                    if let Some(w) = t.window() {
                        w.ask_focus(&t, i, f == func::SET_FOCUS);
                    }
                }
                Value::Void
            }
            func::IN_CAPITALS => Value::Str(self.eval().str().to_uppercase().into()),
            func::AS_NUMBER => {
                let s = self.eval().str();
                n(parse_number(&s, unit::separator()).unwrap_or(0.0) as f64)
            }
            func::IS_NUMBER => {
                let s = self.eval().str();
                Value::Bool(parse_number(&s, unit::separator()).is_some())
            }
            func::BLANK => Value::Bool(self.eval().str().is_empty()),
            func::LETTERS => {
                use unicode_segmentation::UnicodeSegmentation;
                n(self.eval().str().graphemes(true).count() as f64)
            }
            func::WITH_DECIMALS => {
                let x = self.num();
                let digits = self.num().max(0.0) as usize;
                Value::Str(fixed_text(x, digits, unit::separator()))
            }
            func::TIME_NOW => {
                graph::keep_moving();
                n((graph::tick() / 1_000_000) as f64)
            }
            func::SELECT => {
                let item = self.item();
                let (from, to) = (self.num() as i32, self.num() as i32);
                if let Some((t, i)) = item {
                    crate::input::select(&t, i, from, to);
                }
                Value::Void
            }
            func::SELECT_ALL => {
                if let Some((t, i)) = self.item() {
                    crate::input::select_all(&t, i);
                }
                Value::Void
            }
            func::LETTER_SIZES => {
                let m = self.item().map_or([0.0; 4], |(t, i)| t.font_metrics(i));
                Value::structure(m.map(|x| n(x as f64)))
            }
            func::COLOR_SCHEME => n(self.tree.window().map_or(0, |w| w.color_scheme()) as f64),
            func::REDUCED_MOTION => Value::Bool(self.tree.window().is_some_and(|w| w.reduced_motion())),
            _ => Value::Void,
        }
    }
}

/// Puts its arguments in a translated text: `{}` is the next one, `{0}` the
/// first.
pub fn fill(pattern: &str, args: &[Value]) -> SharedText {
    if !pattern.contains(['{', '}']) {
        return pattern.into();
    }
    let mut out = String::with_capacity(pattern.len() + 16);
    let mut rest = pattern;
    let mut next = 0;
    while let Some(i) = rest.find(['{', '}']) {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let end = tail.find('}').filter(|_| !tail.starts_with("{{"));
        let Some(end) = end.filter(|e| *e > 0) else {
            // Written twice, or alone.
            out.push_str(&tail[..1]);
            rest = &tail[if tail.starts_with("{{") || tail.starts_with("}}") { 2 } else { 1 }..];
            continue;
        };
        let arg = |i: usize| args.get(i).map(Value::str);
        let name = tail[1..end].trim();
        let found = if end == 1 {
            next += 1;
            arg(next - 1)
        } else {
            name.parse().ok().and_then(arg)
        };
        out.push_str(found.as_deref().unwrap_or(&tail[..=end]));
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts() {
        let s = |s: &str| Value::Str(s.into());
        assert_eq!(fill("Hello", &[]), "Hello");
        assert_eq!(fill("Hello {}!", &[s("world")]), "Hello world!");
        assert_eq!(fill("-{1}- -{0}-", &[s("45"), s("W")]), "-W- -45-");
        assert_eq!(fill("-{}- -{}-", &[s("45"), s("W")]), "-45- -W-");
        assert_eq!(fill("Hello {{0}} {}", &[s("world")]), "Hello {0} world");
        assert_eq!(fill("{n} of {0} } { {x}", &[s("9")]), "{n} of 9 } { {x}");
    }
}

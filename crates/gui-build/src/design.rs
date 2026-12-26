// SPDX-License-Identifier: GPL-3.0-or-later
//! The design files as they are read, and everything they make: elements,
//! properties, instances of components and trees, each with its number.

use crate::ir::{Expr, Id};
use crate::lex::{Pos, Result, error};
use crate::parse::{self, Access, Component, Element, File, TypeName};
use crate::types::{self, Base, Name, Signature, Struct, Type, name};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// What a name at the top of a file stands for.
#[derive(Clone)]
pub enum Def {
    Component(Rc<Component>, usize),
    /// The number of the global.
    Global(usize),
    Type(Type),
}

pub struct Source {
    pub folder: PathBuf,
    pub names: HashMap<Name, Def>,
}

/// An element as some code sees it: from one of the components it is made of.
/// Layer 0 is where the element is written; the next ones, the roots of the
/// component it is, of the one that component inherits, and so on.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Place {
    pub node: Id,
    pub layer: u32,
}

/// An expression of a file and where it is seen from.
#[derive(Clone, Debug)]
pub struct Code {
    pub expr: Rc<parse::Expr>,
    pub place: Place,
    /// The names of its arguments.
    pub args: Rc<Vec<String>>,
}

/// What makes a property the same one in every instance of its component:
/// the element's number, the part of it and the name.
pub type Key = (u32, &'static str, Name);

pub struct Prop {
    pub name: Name,
    pub ty: Type,
    pub node: Id,
    pub inst: Id,
    pub key: Key,
    pub access: Access,
    pub code: Option<Code>,
    pub motion_code: Option<Vec<(String, Code)>>,
    /// Those it is one with.
    pub link_code: Vec<Code>,
    pub links: Vec<Id>,
    /// The binding, resolved.
    pub value: Option<Expr>,
    pub motion: Option<Expr>,
    /// The value is a part, in percent, of the size of what is around.
    pub percent: bool,
    /// Some code gives it a value.
    pub set: bool,
    /// The engine or the app gives it values.
    pub given: bool,
}

pub enum Member {
    Prop(Id),
    Function(Id),
}

pub struct Layer {
    pub element: Rc<Element>,
    pub scope: Id,
    /// The element it is written in.
    pub around: Option<Place>,
    pub names: HashMap<Name, Member>,
}

pub struct Node {
    pub base: Base,
    pub tree: Id,
    pub parent: Option<Id>,
    pub children: Vec<Id>,
    pub layers: Vec<Layer>,
    /// The properties every element of its kind has, those someone uses.
    pub own: BTreeMap<Name, Id>,
    /// The repeater or the popup it is.
    pub which: Id,
    /// The pieces of a path.
    pub pieces: Vec<Id>,
    /// Accessible properties, as the engine names them.
    pub access: BTreeMap<String, (Option<Code>, Expr)>,
    /// Whose properties and number new ones made for it use.
    pub inst: Id,
    pub number: u32,
    /// Tells apart those the compiler makes for the same element.
    pub part: &'static str,
    /// Takes all its parent has, by default, in each direction.
    pub fill: [bool; 2],
    /// A layout decides where it goes.
    pub cell: bool,
    /// What it asked for before the layout.
    pub limits: Limits,
    /// Its x, y, width and height: 0 for those it has not.
    pub place: [Option<Id>; 4],
    /// The same as code, once nothing else changes them.
    pub rect: Vec<Expr>,
}

/// What an element says about its sizes: horizontal and vertical.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Limits {
    pub min: [Option<Id>; 2],
    pub max: [Option<Id>; 2],
    pub wants: [Option<Id>; 2],
    pub stretch: [Option<Id>; 2],
    /// It has that size and no other.
    pub fixed: [bool; 2],
}

pub struct Scope {
    pub file: usize,
    pub component: Name,
    pub inst: Id,
    /// The one around, for what is repeated or pops up.
    pub parent: Option<Id>,
    pub ids: HashMap<Name, Place>,
    pub root: Place,
    pub rep: Option<Id>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Home {
    Tree(Id),
    Global(Id),
}

/// A component where it is used, or the root of a tree.
pub struct Inst {
    pub home: Home,
    pub parent: Option<Id>,
    /// Instances with the same one keep their properties in the same places.
    pub kind: (u32, u32),
    /// The element that makes it.
    pub number: u32,
    pub children: Vec<Id>,
    pub inits: Vec<(Option<Code>, Expr)>,
    pub changes: Vec<(Id, Option<Code>, Expr)>,
    pub timers: Vec<Id>,
}

pub struct Tree {
    pub name: String,
    pub root: Id,
    /// The room of its sizes, and the function that gives the vertical
    /// one for a width.
    pub asked_room: Option<[Expr; 2]>,
    pub room_at: Option<Id>,
    pub inst: Id,
    /// The instance around it, in the tree that has it.
    pub parent: Option<Id>,
}

pub struct Rep {
    pub node: Id,
    pub inst: Id,
    pub tree: Id,
    pub code: Code,
    /// A `for`; its item's and its index's names.
    pub names: Option<(String, String)>,
    pub model: Option<Expr>,
    pub item: Type,
    pub data: Option<Id>,
    pub index: Option<Id>,
    pub list: Option<List>,
}

/// A `for` right inside a LongList: the engine only makes the rows in sight,
/// one under another, and says how big all of them are.
pub struct List {
    pub pane: Id,
    /// The y and the height of a row.
    pub row: [Id; 2],
}

pub struct Popup {
    pub node: Id,
    pub inst: Id,
    pub tree: Id,
    /// The element it is written in.
    pub anchor: Id,
    /// Whether it is open, for who asks.
    pub open: Option<Id>,
    pub position: Expr,
}

pub struct Function {
    pub args: Rc<Vec<(Name, Type)>>,
    pub result: Type,
    /// None for those the compiler makes.
    pub code: Option<Code>,
    pub inst: Id,
    pub public: bool,
    pub value: Option<Expr>,
}

pub struct Global {
    pub name: Name,
    pub node: Id,
    pub exported: bool,
}

#[derive(Default)]
pub struct Design {
    pub files: Vec<Source>,
    /// Files and pictures it is made of.
    pub read: Vec<PathBuf>,
    pub fonts: Vec<PathBuf>,
    pub images: Vec<PathBuf>,
    pub globals: Vec<Global>,
    pub windows: Vec<(Name, Id)>,
    pub nodes: Vec<Node>,
    pub props: Vec<Prop>,
    pub scopes: Vec<Scope>,
    pub insts: Vec<Inst>,
    pub trees: Vec<Tree>,
    pub reps: Vec<Rep>,
    pub popups: Vec<Popup>,
    pub functions: Vec<Function>,
    pub timers: Vec<Id>,
    /// What each one asks: interval, running, and what it does.
    pub timer_code: Vec<[Expr; 3]>,
    pub locals: Id,
    /// Properties others are one with.
    pub linked: HashSet<Id>,
    pub texts: crate::po::Texts,
    numbers: HashMap<*const Element, u32>,
    /// Kept so that the addresses above stay theirs.
    parsed: Vec<File>,
}

fn add<T>(list: &mut Vec<T>, x: T) -> Id {
    list.push(x);
    list.len() as Id - 1
}

impl Design {
    pub fn node(&self, i: Id) -> &Node {
        &self.nodes[i as usize]
    }
    pub fn node_mut(&mut self, i: Id) -> &mut Node {
        &mut self.nodes[i as usize]
    }
    pub fn prop(&self, i: Id) -> &Prop {
        &self.props[i as usize]
    }
    pub fn prop_mut(&mut self, i: Id) -> &mut Prop {
        &mut self.props[i as usize]
    }
    pub fn inst(&self, i: Id) -> &Inst {
        &self.insts[i as usize]
    }
    pub fn scope(&self, i: Id) -> &Scope {
        &self.scopes[i as usize]
    }
    pub fn layer(&self, p: Place) -> &Layer {
        &self.node(p.node).layers[p.layer as usize]
    }
    pub fn local(&mut self) -> Id {
        self.locals += 1;
        self.locals - 1
    }

    pub fn add_node(&mut self, base: Base, tree: Id, inst: Id, number: u32) -> Id {
        let node = Node {
            base,
            tree,
            parent: None,
            children: Vec::new(),
            layers: Vec::new(),
            own: BTreeMap::new(),
            which: 0,
            pieces: Vec::new(),
            access: BTreeMap::new(),
            inst,
            number,
            part: "",
            fill: [false; 2],
            cell: false,
            limits: Limits::default(),
            place: [None; 4],
            rect: Vec::new(),
        };
        add(&mut self.nodes, node)
    }

    pub fn add_prop(&mut self, name: Name, ty: Type, node: Id, inst: Id, key: (u32, &'static str)) -> Id {
        let p = Prop {
            name,
            ty,
            node,
            inst,
            key: (key.0, key.1, name),
            access: Access::Shared,
            code: None,
            motion_code: None,
            link_code: Vec::new(),
            links: Vec::new(),
            value: None,
            motion: None,
            percent: false,
            set: false,
            given: false,
        };
        add(&mut self.props, p)
    }

    /// One of the properties every element of its kind has.
    pub fn own(&mut self, node: Id, n: &str) -> Option<Id> {
        let x = self.node(node);
        if let Some(p) = x.own.get(n) {
            return Some(*p);
        }
        let ty = x.base.property(n)?;
        let (inst, number, part, given) = (x.inst, x.number, x.part, x.base.given_by_engine(n));
        let n = name(n);
        let p = self.add_prop(n, ty, node, inst, (number, part));
        self.prop_mut(p).given = given;
        self.node_mut(node).own.insert(n, p);
        Some(p)
    }

    pub fn add_inst(&mut self, home: Home, parent: Option<Id>, kind: (u32, u32), number: u32) -> Id {
        let i = Inst {
            home,
            parent,
            kind,
            number,
            children: Vec::new(),
            inits: Vec::new(),
            changes: Vec::new(),
            timers: Vec::new(),
        };
        let i = add(&mut self.insts, i);
        if let Some(p) = parent.filter(|p| self.inst(*p).home == home) {
            self.insts[p as usize].children.push(i);
        }
        i
    }

    pub fn add_scope(&mut self, s: Scope) -> Id {
        add(&mut self.scopes, s)
    }
    pub fn add_tree(&mut self, t: Tree) -> Id {
        add(&mut self.trees, t)
    }
    pub fn add_rep(&mut self, r: Rep) -> Id {
        add(&mut self.reps, r)
    }
    pub fn add_popup(&mut self, p: Popup) -> Id {
        add(&mut self.popups, p)
    }
    pub fn add_function(&mut self, f: Function) -> Id {
        add(&mut self.functions, f)
    }

    pub fn number(&self, e: &Rc<Element>) -> u32 {
        self.numbers[&Rc::as_ptr(e)]
    }

    /// The number of a picture, from 1.
    pub fn image(&mut self, file: usize, path: &str, at: &Pos) -> Result<u32> {
        let path = clean(&self.files[file].folder.join(path));
        if let Some(i) = self.images.iter().position(|p| *p == path) {
            return Ok(i as u32 + 1);
        }
        if !path.is_file() {
            return error(at, format!("there is no picture {}", path.display()));
        }
        self.read.push(path.clone());
        self.images.push(path);
        Ok(self.images.len() as u32)
    }

    /// Reads a file and those it imports; what it exports and its number.
    fn file(&mut self, path: &Path, at: &Pos, open: &mut Vec<PathBuf>, done: &mut Done) -> Result<usize> {
        let path = clean(path);
        if let Some(i) = done.get(&path) {
            return Ok(i.0);
        }
        if open.contains(&path) {
            return error(at, format!("{} imports itself", path.display()));
        }
        let shown = path.display().to_string();
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => return error(at, format!("{shown}: {e}")),
        };
        self.read.push(path.clone());
        let ast = parse::parse(&text, &shown)?;
        open.push(path.clone());
        let folder = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        let mut names = HashMap::new();
        let mut exports = HashMap::new();
        for (list, from, at) in &ast.imports {
            let f = self.file(&folder.join(from), at, open, done)?;
            for (n, here) in list {
                let Some(d) = done.values().find(|d| d.0 == f).and_then(|d| d.1.get(name(n))) else {
                    return error(at, format!("{from} does not export {n}"));
                };
                names.insert(name(here), d.clone());
            }
        }
        for (font, at) in &ast.fonts {
            let font = clean(&folder.join(font));
            if !font.is_file() {
                return error(at, format!("there is no font {}", font.display()));
            }
            if !self.fonts.contains(&font) {
                self.read.push(font.clone());
                self.fonts.push(font);
            }
        }
        for c in &ast.components {
            parse::walk(&c.root, &mut |e| {
                let n = self.numbers.len() as u32 + 1;
                self.numbers.insert(e, n);
            });
        }
        let number = self.files.len();
        self.files.push(Source { folder: folder.clone(), names });
        for s in &ast.structs {
            let t = self.structure(number, &ast, &s.name, 0)?;
            self.files[number].names.insert(name(&s.name), Def::Type(t.clone()));
            if s.exported {
                exports.insert(name(&s.name), Def::Type(t));
            }
        }
        for c in &ast.components {
            let def = if c.global {
                self.globals.push(Global { name: name(&c.name), node: 0, exported: false });
                Def::Global(self.globals.len() - 1)
            } else {
                Def::Component(c.clone(), number)
            };
            if self.files[number].names.insert(name(&c.name), def.clone()).is_some() {
                return error(&c.root.at, format!("there is another {}", c.name));
            }
            if c.exported {
                exports.insert(name(&c.name), def);
            }
        }
        for (n, to, from, at) in &ast.exports {
            let d = match from {
                Some(from) => {
                    let f = self.file(&folder.join(from), at, open, done)?;
                    done.values().find(|d| d.0 == f).and_then(|d| d.1.get(name(n))).cloned()
                }
                None => self.files[number].names.get(name(n)).cloned(),
            };
            let Some(d) = d else { return error(at, format!("there is no {n} to export")) };
            exports.insert(name(to), d);
        }
        // Globals see everything in their file, whatever the order.
        for c in ast.components.iter().filter(|c| c.global) {
            let Def::Global(g) = self.files[number].names[name(&c.name)] else { unreachable!() };
            self.globals[g].node = self.global(g as Id, c, number)?;
        }
        self.parsed.push(ast);
        open.pop();
        done.insert(path, (number, exports));
        Ok(number)
    }

    fn structure(&self, file: usize, ast: &File, n: &str, depth: u32) -> Result<Type> {
        let s = ast.structs.iter().find(|s| s.name == n).expect("who calls saw it");
        let mut fields = Vec::new();
        for (f, t) in &s.fields {
            fields.push((name(f), self.type_in(file, ast, t, depth + 1)?));
        }
        fields.sort_by_key(|f: &(Name, Type)| f.0);
        Ok(Type::Struct(Rc::new(Struct { name: name(n), fields })))
    }

    fn type_in(&self, file: usize, ast: &File, t: &TypeName, depth: u32) -> Result<Type> {
        match t {
            TypeName::Array(t) => Ok(Type::Array(Rc::new(self.type_in(file, ast, t, depth)?))),
            TypeName::Name(n, at) if ast.structs.iter().any(|s| s.name == *n) => {
                if depth > 20 {
                    return error(at, format!("{n} has itself inside"));
                }
                self.structure(file, ast, n, depth)
            }
            t => self.type_named(file, t),
        }
    }

    pub fn type_named(&self, file: usize, t: &TypeName) -> Result<Type> {
        let (n, at) = match t {
            TypeName::Array(t) => return Ok(Type::Array(Rc::new(self.type_named(file, t)?))),
            TypeName::Name(n, at) => (n, at),
        };
        if let Some(Def::Type(t)) = self.files[file].names.get(n.as_str()) {
            return Ok(t.clone());
        }
        Ok(match n.as_str() {
            "bool" => Type::Bool,
            "int" => Type::Int,
            "float" => Type::Float,
            "percent" => Type::Percent,
            "length" => Type::Length,
            "physical-length" => Type::Phx,
            "duration" => Type::Duration,
            "angle" => Type::Angle,
            "string" => Type::String,
            "color" => Type::Color,
            "brush" => Type::Brush,
            "image" => Type::Image,
            "Point" | "KeyPress" | "MouseEvent" | "WheelEvent" | "HeldKeys" => types::structure(name(n)),
            n => match types::ENUMS.iter().find(|e| e.name == n) {
                Some(e) => Type::Enum(e),
                None => return error(at, format!("there is no type {n}")),
            },
        })
    }

    fn global(&mut self, g: Id, c: &Rc<Component>, file: usize) -> Result<Id> {
        let number = self.number(&c.root);
        let inst = self.add_inst(Home::Global(g), None, (number, 0), number);
        let node = self.add_node(Base::Global, 0, inst, number);
        let root = Place { node, layer: 0 };
        let scope = self.add_scope(Scope {
            file,
            component: name(&c.name),
            inst,
            parent: None,
            ids: HashMap::new(),
            root,
            rep: None,
        });
        if let Some(e) = c.root.children.first() {
            let at = match e {
                parse::Child::Element(e) | parse::Child::If(_, e) | parse::Child::For { element: e, .. } => &e.at,
                parse::Child::Children(at) => at,
            };
            return error(at, "a global cannot have elements");
        }
        self.node_mut(node).layers.push(Layer { element: c.root.clone(), scope, around: None, names: HashMap::new() });
        self.declare(root)?;
        self.bind(root)?;
        Ok(node)
    }

    /// The properties, callbacks and functions one layer adds.
    pub fn declare(&mut self, p: Place) -> Result<()> {
        let layer = self.layer(p);
        let (e, scope) = (layer.element.clone(), layer.scope);
        let (file, inst) = (self.scope(scope).file, self.scope(scope).inst);
        let number = self.number(&e);
        for x in &e.properties {
            let ty = self.type_named(file, &x.ty)?;
            let id = self.add_prop(name(&x.name), ty, p.node, inst, (number, "property"));
            self.prop_mut(id).access = x.access;
            self.add_member(p, &x.name, Member::Prop(id), &x.at)?;
        }
        for x in &e.functions {
            let mut args = Vec::new();
            for (n, t) in &x.args {
                args.push((name(n), self.type_named(file, t)?));
            }
            let result = match &x.result {
                Some(t) => self.type_named(file, t)?,
                None => Type::Void,
            };
            let member = match &x.body {
                Some(body) => {
                    let names = args.iter().map(|a| a.0.to_string()).collect();
                    let code = Code { expr: body.clone(), place: p, args: Rc::new(names) };
                    let code = Some(code);
                    let f = Function { args: Rc::new(args), result, code, inst, public: x.public, value: None };
                    Member::Function(self.add_function(f))
                }
                None => {
                    let args = args.into_iter().map(|a| a.1).collect();
                    let ty = Type::Callback(Rc::new(Signature { args, result }));
                    Member::Prop(self.add_prop(name(&x.name), ty, p.node, inst, (number, "property")))
                }
            };
            self.add_member(p, &x.name, member, &x.at)?;
        }
        Ok(())
    }

    fn add_member(&mut self, p: Place, n: &str, m: Member, at: &Pos) -> Result<()> {
        if self.node(p.node).base.property(n).is_some() {
            return error(at, format!("every {:?} has its own {n}", self.node(p.node).base));
        }
        let names = &mut self.node_mut(p.node).layers[p.layer as usize].names;
        if names.insert(name(n), m).is_some() {
            return error(at, format!("there is another {n}"));
        }
        Ok(())
    }

    /// A property or function of an element as seen from a place: those the
    /// layer has and those inside it, then the ones of its kind.
    pub fn member(&self, p: Place, n: &str) -> Option<(&Member, u32)> {
        let layers = self.node(p.node).layers.iter().enumerate().skip(p.layer as usize);
        layers.filter_map(|(i, l)| l.names.get(n).map(|m| (m, i as u32))).next()
    }

    /// Notes the bindings, animations and code one layer has. The ones
    /// outside have to be noted before.
    pub fn bind(&mut self, p: Place) -> Result<()> {
        let e = self.layer(p).element.clone();
        let inst = self.scope(self.layer(p).scope).inst;
        let none: Rc<Vec<String>> = Rc::default();
        for b in &e.bindings {
            let code = Code { expr: b.value.clone(), place: p, args: Rc::new(b.args.clone()) };
            if let Some(what) = b.name.strip_prefix("reader-") {
                let key = pascal(what);
                self.node_mut(p.node).access.entry(key).or_insert((Some(code), Expr::Void));
                continue;
            }
            let id = self.wanted(p, &b.name, &b.at)?;
            let x = self.prop_mut(id);
            if matches!(x.ty, Type::Callback(_)) && b.two_way {
                return error(&b.at, "a callback that is another one is not supported");
            }
            if b.two_way {
                x.link_code.push(code);
            } else if x.code.is_none() {
                x.code = Some(code);
            }
        }
        for a in &e.animations {
            for n in &a.names {
                let id = self.wanted(p, n, &a.at)?;
                let code = |e: &Rc<parse::Expr>| Code { expr: e.clone(), place: p, args: none.clone() };
                let x = self.prop_mut(id);
                if x.motion_code.is_none() {
                    x.motion_code = Some(a.fields.iter().map(|(n, e)| (n.clone(), code(e))).collect());
                }
            }
        }
        for i in &e.inits {
            let code = Code { expr: i.clone(), place: p, args: none.clone() };
            self.insts[inst as usize].inits.push((Some(code), Expr::Void));
        }
        for (n, expr, at) in &e.changes {
            let id = self.wanted(p, n, at)?;
            let code = Code { expr: expr.clone(), place: p, args: none.clone() };
            self.insts[inst as usize].changes.push((id, Some(code), Expr::Void));
        }
        Ok(())
    }

    fn wanted(&mut self, p: Place, n: &str, at: &Pos) -> Result<Id> {
        match self.member(p, n) {
            Some((Member::Prop(id), layer)) => {
                let id = *id;
                if layer != p.layer && self.prop(id).access == Access::Own {
                    return error(at, format!("{n} is private"));
                }
                Ok(id)
            }
            Some((Member::Function(_), _)) => error(at, format!("{n} is a function")),
            None => match self.own(p.node, n) {
                Some(id) => Ok(id),
                None => error(at, format!("{:?} has no {n}", self.node(p.node).base)),
            },
        }
    }
}

/// Files read: their numbers and what they export.
type Done = HashMap<PathBuf, (usize, HashMap<Name, Def>)>;

/// Reads a design from its main file: its globals, and its windows unfolded.
pub fn load(main: &Path) -> Result<Design> {
    let mut d = Design::default();
    let mut done = Done::new();
    let file = d.file(main, &Pos::default(), &mut Vec::new(), &mut done)?;
    let mut exports: Vec<(Name, Def)> =
        done.into_values().find(|x| x.0 == file).expect("just read").1.into_iter().collect();
    exports.sort_by_key(|x| x.0);
    for (n, def) in exports {
        match def {
            Def::Global(g) => d.globals[g].exported = true,
            Def::Component(c, f) => {
                let t = d.window(&c, f)?;
                d.windows.push((n, t));
            }
            Def::Type(_) => {}
        }
    }
    Ok(d)
}

/// `a/b/../c` as `a/c`, so that a file has only one path.
fn clean(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir if out.file_name().is_some() => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

/// `action-set-value` as `ActionSetValue`.
fn pascal(s: &str) -> String {
    s.split('-').map(|w| w[..1].to_uppercase() + &w[1..]).collect()
}

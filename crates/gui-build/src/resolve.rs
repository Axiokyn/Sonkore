// SPDX-License-Identifier: GPL-3.0-or-later
//! Gives every name in an expression its meaning, and every expression its
//! type.

use crate::defs::func;
use crate::design::{Code, Def, Design, Home, Member, Place};
use crate::ir::{Expr, Id, binary, choice, num};
use crate::lex::{Pos, Result, Unit, error};
use crate::parse::{self, Access, Kind, Part, Stmt};
use crate::types::{self, Base, Enum, Name, Struct, Type, name, pixels, structure};
use std::rc::Rc;

/// Where some code is, and what it has seen so far.
struct Cx {
    place: Place,
    scope: Id,
    file: usize,
    args: Vec<(Name, Type)>,
    locals: Vec<(Name, Id, Type)>,
    /// What a `return` gives.
    result: Type,
}

/// What a name stands for.
enum Found {
    Value(Expr, Type),
    Element(Place),
    Enum(&'static Enum),
    /// Colors, Key…
    Space(Name),
    Callback(Id),
    Function(Id),
    Builtin(Name),
    /// A function of a value.
    Method(Name, Expr, Type),
    ElementMethod(Name, Id),
}

type Typed = (Expr, Type);

/// Those that can be a part of the parent's.
const SIZES: &[&str] = &["width", "height", "wanted-width", "wanted-height"];

/// What the function goes on with after an `if` that may return.
#[derive(Clone, Copy)]
struct Rest<'a> {
    list: &'a [Stmt],
    /// Locals seen there.
    locals: usize,
    then: Option<&'a Rest<'a>>,
}

impl Design {
    /// Resolves everything the design has written.
    pub fn resolve(&mut self) -> Result<()> {
        let mut i = 0;
        // Resolving may ask for more properties: they are added at the end.
        while i < self.props.len() {
            self.resolve_prop(i as Id)?;
            i += 1;
        }
        for i in 0..self.functions.len() {
            let f = &self.functions[i];
            let (code, args, result) = (f.code.clone(), f.args.clone(), f.result.clone());
            let e = self.code(&code.expect("only the design's are here yet"), &args, &result)?;
            self.functions[i].value = Some(e);
        }
        for r in 0..self.reps.len() as Id {
            self.model(r)?;
        }
        for i in 0..self.insts.len() {
            for k in 0..self.insts[i].inits.len() {
                let Some(code) = self.insts[i].inits[k].0.clone() else { continue };
                self.insts[i].inits[k].1 = self.code(&code, &[], &Type::Void)?;
            }
            for k in 0..self.insts[i].changes.len() {
                let Some(code) = self.insts[i].changes[k].1.clone() else { continue };
                self.insts[i].changes[k].2 = self.code(&code, &[], &Type::Void)?;
            }
        }
        for n in 0..self.nodes.len() as Id {
            for (what, (code, _)) in self.node(n).access.clone() {
                let Some(code) = code else { continue };
                let e = self.accessible(&what, &code)?;
                self.node_mut(n).access.insert(what, (None, e));
            }
        }
        // Those asked for by the last ones.
        while i < self.props.len() {
            self.resolve_prop(i as Id)?;
            i += 1;
        }
        Ok(())
    }

    fn resolve_prop(&mut self, i: Id) -> Result<()> {
        let ty = self.prop(i).ty.clone();
        if let Some(code) = self.prop(i).code.clone() {
            let e = match &ty {
                Type::Callback(f) => {
                    if code.args.len() > f.args.len() {
                        return error(&code.expr.at, format!("{} gives {} values", self.prop(i).name, f.args.len()));
                    }
                    // Those without a name here cannot be asked for.
                    let names = code.args.iter().map(|n| name(n)).chain(std::iter::repeat(""));
                    let args: Vec<_> = names.zip(f.args.iter().cloned()).collect();
                    self.code(&code, &args, &f.result)?
                }
                Type::Length if SIZES.contains(&self.prop(i).name) && self.prop(i).key.1.is_empty() => {
                    let mut cx = self.cx(&code, &[], &ty);
                    match self.expr(&mut cx, &code.expr, &ty)? {
                        (e, Type::Percent) => {
                            self.prop_mut(i).percent = true;
                            e
                        }
                        _ => self.code(&code, &[], &ty)?,
                    }
                }
                ty => self.code(&code, &[], ty)?,
            };
            self.prop_mut(i).value = Some(e);
        }
        if let Some(fields) = self.prop(i).motion_code.clone() {
            let e = self.motion(&fields)?;
            self.prop_mut(i).motion = Some(e);
        }
        for code in self.prop(i).link_code.clone() {
            let mut cx = self.cx(&code, &[], &Type::Void);
            let Found::Value(Expr::Prop(other), t) = self.find(&mut cx, &code.expr, &ty)? else {
                return error(&code.expr.at, "only a property can be the same as another");
            };
            if t != ty {
                return error(&code.expr.at, format!("one is {ty} and the other {t}"));
            }
            self.prop_mut(i).links.push(other);
        }
        Ok(())
    }

    /// The structure that says how a property moves.
    fn motion(&mut self, given: &[(String, Code)]) -> Result<Expr> {
        let of = |n: &str| given.iter().find(|g| g.0 == n).map(|g| g.1.clone());
        if let Some((n, c)) = given.iter().find(|g| !crate::defs::MOTION.contains(&g.0.as_str())) {
            return error(&c.expr.at, format!("a movement has no {n}"));
        }
        let curve = Type::Enum(&types::CURVE);
        let curve = of("curve").map_or(Ok(Expr::Enum(&types::CURVE, 0)), |c| self.code(&c, &[], &curve))?;
        let time = of("duration").map_or(Ok(num(0.0)), |c| self.code(&c, &[], &Type::Duration))?;
        // None for who asks the system for less movement.
        let less = Expr::Func(func::REDUCED_MOTION, Vec::new(), Type::Bool);
        Ok(Expr::Struct(structure("Motion"), vec![curve, choice(less, num(0.0), time)]))
    }

    /// An accessible value: texts, or the code of an action.
    fn accessible(&mut self, what: &str, code: &Code) -> Result<Expr> {
        if what == "Role" {
            return self.code(code, &[], &Type::Enum(&types::ROLE));
        }
        if what.starts_with("Action") {
            let args = if what == "ActionSetValue" { vec![Type::String] } else { Vec::new() };
            let names = code.args.iter().map(|n| name(n));
            return self.code(code, &names.zip(args).collect::<Vec<_>>(), &Type::Void);
        }
        let mut cx = self.cx(code, &[], &Type::String);
        let want = if what == "Orientation" { Type::Enum(&types::ORIENTATION) } else { Type::Void };
        let (e, ty) = self.expr(&mut cx, &code.expr, &want)?;
        Ok(match ty {
            Type::Bool => crate::ir::choice(e, Expr::Str("true"), Expr::Str("false")),
            // Its value's name.
            Type::Enum(_) => Expr::Cast(Box::new(e), Type::String),
            ty => self.convert(e, &ty, &Type::String, &code.expr.at)?,
        })
    }

    fn cx(&self, code: &Code, args: &[(Name, Type)], result: &Type) -> Cx {
        let scope = self.layer(code.place).scope;
        Cx {
            place: code.place,
            scope,
            file: self.scope(scope).file,
            args: args.to_vec(),
            locals: Vec::new(),
            result: result.clone(),
        }
    }

    /// Some code as a value of a type.
    fn code(&mut self, code: &Code, args: &[(Name, Type)], ty: &Type) -> Result<Expr> {
        let mut cx = self.cx(code, args, ty);
        if let Kind::Block(list) = &code.expr.kind {
            if returns(list) {
                return self.flow(&mut cx, Rest { list, locals: 0, then: None });
            }
        }
        self.typed(&mut cx, &code.expr, ty)
    }

    /// The model of a `for`, or the condition of an `if`, and what it gives.
    pub fn model(&mut self, r: Id) -> Result<Type> {
        let rep = &self.reps[r as usize];
        if rep.model.is_some() {
            return Ok(rep.item.clone());
        }
        let (code, names) = (rep.code.clone(), rep.names.is_some());
        let (e, item) = if names {
            let mut cx = self.cx(&code, &[], &Type::Void);
            let (e, ty) = self.expr(&mut cx, &code.expr, &Type::Void)?;
            let item = match &ty {
                Type::Array(t) => (**t).clone(),
                Type::Int | Type::Float => Type::Int,
                t => return error(&code.expr.at, format!("`for` cannot go over {t}")),
            };
            (self.convert(e, &ty, &Type::Model, &code.expr.at)?, item)
        } else {
            (self.code(&code, &[], &Type::Bool)?, Type::Void)
        };
        let rep = &mut self.reps[r as usize];
        rep.model = Some(e);
        rep.item = item.clone();
        Ok(item)
    }

    /// The property with the item, or with its index, of a `for`.
    pub fn row(&mut self, r: Id, index: bool) -> Result<(Id, Type)> {
        let item = self.model(r)?;
        let rep = &self.reps[r as usize];
        let ty = if index { Type::Int } else { item };
        if let Some(p) = if index { rep.index } else { rep.data } {
            return Ok((p, ty));
        }
        let (node, inst) = (self.trees[rep.tree as usize].root, self.trees[rep.tree as usize].inst);
        let number = self.inst(inst).number;
        let n = if index { "index" } else { "data" };
        let p = self.add_prop(n, ty.clone(), node, inst, (number, "row"));
        self.prop_mut(p).given = true;
        let rep = &mut self.reps[r as usize];
        *(if index { &mut rep.index } else { &mut rep.data }) = Some(p);
        Ok((p, ty))
    }

    fn typed(&mut self, cx: &mut Cx, e: &parse::Expr, ty: &Type) -> Result<Expr> {
        let (x, from) = self.expr(cx, e, ty)?;
        self.convert(x, &from, ty, &e.at)
    }

    /// An expression and its type; `want` helps with names and structures.
    fn expr(&mut self, cx: &mut Cx, e: &parse::Expr, want: &Type) -> Result<Typed> {
        let at = &e.at;
        Ok(match &e.kind {
            Kind::Number(n, u) => {
                let n = match u {
                    Unit::Seconds => n * 1000.0,
                    Unit::Rad => n * 360.0 / std::f32::consts::TAU as f64,
                    _ => *n,
                };
                (num(n), Type::of_unit(*u))
            }
            Kind::Text(t) => (Expr::Str(name(t)), Type::String),
            Kind::Template(parts) => {
                let mut all: Option<Expr> = None;
                for p in parts {
                    let x = match p {
                        Part::Text(t) if t.is_empty() => continue,
                        Part::Text(t) => Expr::Str(name(t)),
                        Part::Code(e) => self.typed(cx, e, &Type::String)?,
                    };
                    all = Some(match all {
                        Some(a) => binary('+', a, x, Type::String),
                        None => x,
                    });
                }
                (all.unwrap_or(Expr::Str("")), Type::String)
            }
            Kind::Color(c) => (Expr::Color(*c), Type::Color),
            Kind::Name(_) | Kind::Member(..) => match self.find(cx, e, want)? {
                Found::Value(e, t) => (e, t),
                Found::Element(_) => return error(at, "an element is not a value"),
                Found::Enum(e) => return error(at, format!("{} is not a value: it has some", e.name)),
                Found::Space(n) => return error(at, format!("{n} is not a value: it has some")),
                _ => return error(at, "a function has to be called"),
            },
            Kind::Index(a, i) => {
                let (a, ty) = self.expr(cx, a, &Type::Void)?;
                let Type::Array(of) = &ty else { return error(at, format!("{ty} has no elements")) };
                let i = self.typed(cx, i, &Type::Int)?;
                (Expr::Index(Box::new(a), Box::new(i), (**of).clone()), (**of).clone())
            }
            Kind::Call(f, args) => self.call(cx, f, args, want, at)?,
            Kind::Unary('!', e) => (Expr::Not(Box::new(self.typed(cx, e, &Type::Bool)?)), Type::Bool),
            Kind::Unary(op, e) => {
                let (x, ty) = self.expr(cx, e, want)?;
                if !ty.is_number() {
                    return error(at, format!("“{op}” before {ty}"));
                }
                match (op, x) {
                    ('-', Expr::Num(n)) => (num(-n), ty),
                    ('-', x) => (Expr::Neg(Box::new(x)), ty),
                    (_, x) => (x, ty),
                }
            }
            Kind::Binary(op, a, b) => self.operation(cx, *op, a, b, want, at)?,
            Kind::Choice(c, a, b) => {
                let c = self.typed(cx, c, &Type::Bool)?;
                let (x, tx) = self.expr(cx, a, want)?;
                let (y, ty) = self.expr(cx, b, want)?;
                let Some(t) = common(&tx, &ty) else { return error(at, format!("it is {tx} or {ty}")) };
                let (x, y) = (self.convert(x, &tx, &t, &a.at)?, self.convert(y, &ty, &t, &b.at)?);
                (crate::ir::choice(c, x, y), t)
            }
            Kind::Object(given) => {
                let mut fields = Vec::new();
                for (n, e) in given {
                    let want = want.field(n).map_or(Type::Void, |f| f.1);
                    let (x, ty) = self.expr(cx, e, &want)?;
                    fields.push((name(n), ty, x));
                }
                fields.sort_by_key(|f| f.0);
                if fields.windows(2).any(|f| f[0].0 == f[1].0) {
                    return error(at, "a field is twice");
                }
                let ty = fields.iter().map(|f| (f.0, f.1.clone())).collect();
                let ty = Type::Struct(Rc::new(Struct { name: "", fields: ty }));
                (Expr::Struct(ty.clone(), fields.into_iter().map(|f| f.2).collect()), ty)
            }
            Kind::Array(list) => {
                let of = match want {
                    Type::Array(t) => Some((**t).clone()),
                    _ => None,
                };
                let hint = of.clone().unwrap_or(Type::Void);
                let mut all = Vec::new();
                for e in list {
                    all.push((self.expr(cx, e, &hint)?, &e.at));
                }
                let of = match of {
                    Some(t) => t,
                    None => {
                        let mut t = Type::Void;
                        for ((_, x), at) in &all {
                            t = match common(&t, x) {
                                _ if t == Type::Void => x.clone(),
                                Some(c) => c,
                                None => return error(at, format!("this one is {x} and the others {t}")),
                            };
                        }
                        t
                    }
                };
                let mut values = Vec::new();
                for ((e, t), at) in all {
                    values.push(self.convert(e, &t, &of, at)?);
                }
                (Expr::Array(of.clone(), values), Type::Array(Rc::new(of)))
            }
            Kind::Tr(tr) => {
                let mut args = Vec::new();
                for a in &tr.args {
                    args.push(self.typed(cx, a, &Type::String)?);
                }
                let context = tr.context.as_deref().unwrap_or(self.scope(cx.scope).component);
                (Expr::Text(self.texts.number(context, &tr.text), args), Type::String)
            }
            Kind::Image(path) => (Expr::Image(self.image(cx.file, path, at)?), Type::Image),
            Kind::Linear(angle, stops) => {
                let angle = self.typed(cx, angle, &Type::Angle)?;
                (Expr::Linear(Box::new(angle), self.stops(cx, stops)?), Type::Brush)
            }
            Kind::Radial(place, stops) => {
                let mut place = place.iter().map(|e| self.typed(cx, e, &Type::Length)).collect::<Result<Vec<_>>>()?;
                // Written before the centre, read after it.
                place.rotate_left(1);
                let place = Box::new(<[Expr; 3]>::try_from(place).expect("three"));
                (Expr::Radial(place, self.stops(cx, stops)?), Type::Brush)
            }
            Kind::Block(list) => {
                let locals = cx.locals.len();
                let r = self.block(cx, list, want);
                cx.locals.truncate(locals);
                r?
            }
        })
    }

    fn stops(&mut self, cx: &mut Cx, list: &[(parse::Expr, parse::Expr)]) -> Result<Vec<(Expr, Expr)>> {
        let one = |(c, at): &(parse::Expr, parse::Expr)| {
            Ok((self.typed(cx, c, &Type::Color)?, self.typed(cx, at, &Type::Float)?))
        };
        list.iter().map(one).collect()
    }

    fn block(&mut self, cx: &mut Cx, list: &[Stmt], want: &Type) -> Result<Typed> {
        let mut all = Vec::new();
        let mut ty = Type::Void;
        for (i, s) in list.iter().enumerate() {
            let last = i + 1 == list.len();
            let (e, t) = self.statement(cx, s, if last { want } else { &Type::Void })?;
            all.push(e);
            ty = t;
        }
        Ok(match all.len() {
            0 => (Expr::Void, Type::Void),
            1 => (all.pop().unwrap(), ty),
            _ => (Expr::Block(all), ty),
        })
    }

    fn statement(&mut self, cx: &mut Cx, s: &Stmt, want: &Type) -> Result<Typed> {
        match s {
            Stmt::Value(e) => self.expr(cx, e, want),
            Stmt::Let(n, ty, e) => {
                let (x, t) = match ty {
                    Some(t) => {
                        let t = self.type_named(cx.file, t)?;
                        (self.typed(cx, e, &t)?, t)
                    }
                    None => self.expr(cx, e, &Type::Void)?,
                };
                let id = self.local();
                cx.locals.push((name(n), id, t));
                Ok((Expr::Let(id, Box::new(x)), Type::Void))
            }
            Stmt::Assign(op, to, e) => Ok((self.assign(cx, *op, to, e)?, Type::Void)),
            Stmt::If(c, yes, no) => {
                let c = self.typed(cx, c, &Type::Bool)?;
                let Some(no) = no else {
                    let yes = self.expr(cx, yes, &Type::Void)?.0;
                    return Ok((crate::ir::choice(c, yes, Expr::Void), Type::Void));
                };
                let (a, ta) = self.expr(cx, yes, want)?;
                let (b, tb) = self.expr(cx, no, want)?;
                let (a, b, ty) = match common(&ta, &tb) {
                    Some(t) if ta != Type::Void && tb != Type::Void => {
                        (self.convert(a, &ta, &t, &yes.at)?, self.convert(b, &tb, &t, &no.at)?, t)
                    }
                    _ => (a, b, Type::Void),
                };
                Ok((crate::ir::choice(c, a, b), ty))
            }
            Stmt::Return(_, at) => error(at, "`return` cannot be here"),
        }
    }

    /// Code with some `return`: what follows an `if` goes inside its branches.
    fn flow(&mut self, cx: &mut Cx, rest: Rest) -> Result<Expr> {
        let mut all = Vec::new();
        let result = cx.result.clone();
        for (i, s) in rest.list.iter().enumerate() {
            match s {
                Stmt::Return(e, at) => {
                    all.push(match e {
                        Some(e) => self.typed(cx, e, &result)?,
                        None if result == Type::Void => Expr::Void,
                        None => return error(at, format!("{result} has to be returned")),
                    });
                    return Ok(block_of(all));
                }
                Stmt::If(c, yes, no) if returns(std::slice::from_ref(s)) => {
                    let c = self.typed(cx, c, &Type::Bool)?;
                    let after = Rest { list: &rest.list[i + 1..], locals: cx.locals.len(), then: rest.then };
                    let list = |e: &'_ parse::Expr| match &e.kind {
                        Kind::Block(l) => l.clone(),
                        _ => vec![Stmt::Value(e.clone())],
                    };
                    let (yes, no) = (list(yes), no.as_ref().map(list).unwrap_or_default());
                    let then = Some(&after);
                    let a = self.flow(cx, Rest { list: &yes, locals: 0, then })?;
                    cx.locals.truncate(after.locals);
                    let b = self.flow(cx, Rest { list: &no, locals: 0, then })?;
                    cx.locals.truncate(after.locals);
                    all.push(crate::ir::choice(c, a, b));
                    return Ok(block_of(all));
                }
                s => {
                    let last = i + 1 == rest.list.len() && rest.then.is_none();
                    let (e, t) = self.statement(cx, s, if last { &result } else { &Type::Void })?;
                    all.push(if last { self.convert(e, &t, &result, &cx_at(s))? } else { e });
                }
            }
        }
        if let Some(next) = rest.then {
            cx.locals.truncate(next.locals);
            let e = self.flow(cx, *next)?;
            match e {
                Expr::Block(more) => all.extend(more),
                Expr::Void if !all.is_empty() => {}
                e => all.push(e),
            }
        }
        Ok(block_of(all))
    }

    fn assign(&mut self, cx: &mut Cx, op: char, to: &parse::Expr, e: &parse::Expr) -> Result<Expr> {
        let Found::Value(target, ty) = self.find(cx, to, &Type::Void)? else {
            return error(&to.at, "only a property can be given a value");
        };
        let value = match op {
            '=' => self.typed(cx, e, &ty)?,
            '+' if ty == Type::String => binary('+', target.clone(), self.typed(cx, e, &ty)?, Type::String),
            _ if !ty.is_number() => return error(&to.at, format!("“{op}=” on {ty}")),
            '+' | '-' => binary(op, target.clone(), self.typed(cx, e, &ty)?, ty.clone()),
            _ => binary(op, target.clone(), self.typed(cx, e, &Type::Float)?, ty.clone()),
        };
        self.store(target, value, &to.at)
    }

    /// Gives a value to a property, or to a field of one.
    fn store(&mut self, target: Expr, value: Expr, at: &Pos) -> Result<Expr> {
        match target {
            Expr::Prop(p) => {
                self.prop_mut(p).set = true;
                Ok(Expr::Set(p, Box::new(value)))
            }
            Expr::Field(of, i, _) => {
                let ty = self.type_of(&of);
                let Type::Struct(s) = &ty else { return error(at, "only a property can be given a value") };
                let old = self.local();
                let field = |(k, (_, t)): (usize, &(Name, Type))| match k as u32 == i {
                    true => value.clone(),
                    false => Expr::Field(Box::new(Expr::Local(old, ty.clone())), k as u32, t.clone()),
                };
                let new = Expr::Struct(ty.clone(), s.fields.iter().enumerate().map(field).collect());
                Ok(Expr::Block(vec![Expr::Let(old, of.clone()), self.store(*of, new, at)?]))
            }
            _ => error(at, "only a property can be given a value"),
        }
    }

    fn operation(
        &mut self,
        cx: &mut Cx,
        op: char,
        a: &parse::Expr,
        b: &parse::Expr,
        want: &Type,
        at: &Pos,
    ) -> Result<Typed> {
        match op {
            '&' | '|' => {
                let (a, b) = (self.typed(cx, a, &Type::Bool)?, self.typed(cx, b, &Type::Bool)?);
                Ok((binary(op, a, b, Type::Bool), Type::Bool))
            }
            '=' | '!' | '<' | '>' | 'L' | 'G' => {
                let (x, tx) = self.expr(cx, a, &Type::Void)?;
                let (y, ty) = self.expr(cx, b, &tx)?;
                let Some(t) = common(&tx, &ty) else { return error(at, format!("{tx} compared with {ty}")) };
                if !matches!(op, '=' | '!') && !t.is_number() {
                    return error(at, format!("no order between two {t}"));
                }
                let (x, y) = (self.convert(x, &tx, &t, &a.at)?, self.convert(y, &ty, &t, &b.at)?);
                Ok((binary(op, x, y, Type::Bool), Type::Bool))
            }
            '+' | '-' => {
                let (x, tx) = self.expr(cx, a, want)?;
                let (y, ty) = self.expr(cx, b, want)?;
                let t = if op == '+' && (tx == Type::String || ty == Type::String) {
                    Type::String
                } else {
                    let units = |t: &&Type| matches!(t, Type::Units(_));
                    let one = [&tx, &ty].into_iter().find(|t| t.unit().is_some());
                    one.or([&tx, &ty].into_iter().find(units)).cloned().unwrap_or(Type::Float)
                };
                let (x, y) = (self.convert(x, &tx, &t, &a.at)?, self.convert(y, &ty, &t, &b.at)?);
                Ok((binary(op, x, y, t.clone()), t))
            }
            _ => {
                let (mut x, tx) = self.expr(cx, a, &Type::Void)?;
                let (mut y, ty) = self.expr(cx, b, &Type::Void)?;
                let mut units: Vec<(Unit, i8)> = Vec::new();
                for (e, t, sign) in [(&mut x, &tx, 1), (&mut y, &ty, if op == '/' { -1 } else { 1 })] {
                    // A percentage is a number here too.
                    let Some(u) = t.units() else { return error(at, format!("“{op}” with {t}")) };
                    if u.is_empty() {
                        *e = self.convert(std::mem::replace(e, Expr::Void), t, &Type::Float, at)?;
                    }
                    for (unit, n) in u {
                        match units.iter_mut().find(|x| x.0 == unit) {
                            Some(x) => x.1 += n * sign,
                            None => units.push((unit, n * sign)),
                        }
                    }
                }
                let t = Type::of_units(units);
                Ok((binary(op, x, y, t.clone()), t))
            }
        }
    }

    /// `e`, a value of a type, as a value of another.
    pub fn convert(&mut self, e: Expr, from: &Type, to: &Type, at: &Pos) -> Result<Expr> {
        if from == to || *to == Type::Void {
            return Ok(e);
        }
        let cast = |e: Expr| Ok(Expr::Cast(Box::new(e), to.clone()));
        let e = match e {
            Expr::If(v) if *from != Type::Void => {
                let [c, a, b] = *v;
                let (a, b) = (self.convert(a, from, to, at)?, self.convert(b, from, to, at)?);
                return Ok(crate::ir::choice(c, a, b));
            }
            Expr::Num(0.0) if to.is_number() && to.unit().is_some() => return Ok(e),
            e => e,
        };
        match (from, to) {
            (Type::Percent, Type::Float) => cast(binary('*', e, num(0.01), Type::Float)),
            (Type::Float, Type::Int) => cast(e),
            (Type::Int, Type::Float) => Ok(e),
            (Type::Int | Type::Float, Type::String | Type::Model) => cast(e),
            (Type::Color, Type::Brush) | (Type::Array(_), Type::Model) => Ok(e),
            (Type::Brush, Type::Color) => cast(e),
            (Type::Array(_), Type::Array(b)) => {
                let Expr::Array(a, values) = e else { return error(at, format!("this is {from}, not {to}")) };
                let values = values.into_iter().map(|v| self.convert(v, &a, b, at)).collect::<Result<_>>()?;
                Ok(Expr::Array((**b).clone(), values))
            }
            (Type::Struct(a), Type::Struct(b)) => {
                if let Expr::Struct(_, values) = e {
                    if let Some(f) = a.fields.iter().find(|f| b.fields.iter().all(|x| x.0 != f.0)) {
                        return error(at, format!("{to} has no {}", f.0));
                    }
                    let mut values: Vec<_> = a.fields.iter().zip(values).collect();
                    let mut all = Vec::new();
                    for (n, t) in &b.fields {
                        all.push(match values.iter().position(|v| v.0.0 == *n) {
                            Some(i) => {
                                let (f, v) = values.swap_remove(i);
                                self.convert(v, &f.1, t, at)?
                            }
                            None => default(t),
                        });
                    }
                    return Ok(Expr::Struct(to.clone(), all));
                }
                if a.fields == b.fields {
                    return Ok(e);
                }
                let old = self.local();
                let mut all = Vec::new();
                for (n, t) in &b.fields {
                    all.push(match from.field(n) {
                        Some((i, f)) => {
                            let e = Expr::Field(Box::new(Expr::Local(old, from.clone())), i as u32, f.clone());
                            self.convert(e, &f, t, at)?
                        }
                        None => return error(at, format!("{from} has no {n}")),
                    });
                }
                Ok(Expr::Block(vec![Expr::Let(old, Box::new(e)), Expr::Struct(to.clone(), all)]))
            }
            _ => {
                let power = match (from.units(), to.units()) {
                    (Some(a), Some(b)) => pixels(&a, &b),
                    _ => None,
                };
                let Some(power) = power else { return error(at, format!("this is {from}, not {to}")) };
                let mut e = e;
                for _ in 0..power.abs() {
                    let scale = Expr::Func(func::SCALE_FACTOR, Vec::new(), Type::Float);
                    e = binary(if power < 0 { '*' } else { '/' }, e, scale, to.clone());
                }
                cast(e)
            }
        }
    }

    /// The meaning of a name, or of something of what is before the dot.
    fn find(&mut self, cx: &mut Cx, e: &parse::Expr, want: &Type) -> Result<Found> {
        let at = &e.at;
        match &e.kind {
            Kind::Name(n) => self.look(cx, n, want, at),
            Kind::Member(of, n) => match self.find(cx, of, &Type::Void)? {
                Found::Element(p) => self.member_of(p, n, at),
                Found::Enum(e) => match e.values.iter().position(|v| v == n) {
                    Some(i) => Ok(Found::Value(Expr::Enum(e, i as u32), Type::Enum(e))),
                    None => error(at, format!("{} has no {n}", e.name)),
                },
                Found::Space(space) => {
                    let found = match space {
                        "Colors" => types::color(n).map(|c| (Expr::Color(c), Type::Color)),
                        "Key" => types::key(n).map(|c| (Expr::Str(name(&c.to_string())), Type::String)),
                        "Math" => return self.function_named(n, at),
                        _ => None,
                    };
                    match found {
                        Some((e, t)) => Ok(Found::Value(e, t)),
                        None => error(at, format!("{space} has no {n}")),
                    }
                }
                Found::Value(e, t) => self.member_of_value(e, t, n, at),
                _ => error(at, "a function has nothing inside"),
            },
            _ => {
                let (e, t) = self.expr(cx, e, want)?;
                Ok(Found::Value(e, t))
            }
        }
    }

    fn look(&mut self, cx: &Cx, n: &str, want: &Type, at: &Pos) -> Result<Found> {
        if let Some((_, id, t)) = cx.locals.iter().rev().find(|l| l.0 == n) {
            return Ok(Found::Value(Expr::Local(*id, t.clone()), t.clone()));
        }
        if let Some(i) = cx.args.iter().position(|a| a.0 == n) {
            let t = cx.args[i].1.clone();
            return Ok(Found::Value(Expr::Arg(i as u32, t.clone()), t));
        }
        match n {
            "self" => return Ok(Found::Element(cx.place)),
            "parent" => {
                return match self.layer(cx.place).around {
                    Some(p) => Ok(Found::Element(p)),
                    None => error(at, "the root of a component has no parent"),
                };
            }
            "root" => return Ok(Found::Element(self.scope(cx.scope).root)),
            "true" | "false" => return Ok(Found::Value(Expr::Bool(n == "true"), Type::Bool)),
            _ => {}
        }
        let mut scope = Some(cx.scope);
        while let Some(s) = scope {
            if let Some(p) = self.scope(s).ids.get(n) {
                return Ok(Found::Element(*p));
            }
            scope = self.scope(s).parent;
        }
        let mut place = Some(cx.place);
        while let Some(p) = place {
            let layer = self.layer(p);
            let rep = self
                .scope(layer.scope)
                .rep
                .filter(|r| p == Place { node: self.trees[self.reps[*r as usize].tree as usize].root, layer: 0 });
            if let Some((r, Some((item, index)))) = rep.map(|r| (r, &self.reps[r as usize].names)) {
                if n == index || n == item {
                    let (p, t) = self.row(r, n == index)?;
                    return Ok(Found::Value(Expr::Prop(p), t));
                }
            }
            match layer.names.get(n) {
                Some(Member::Prop(p)) => return Ok(self.found_prop(*p)),
                Some(Member::Function(f)) => return Ok(Found::Function(*f)),
                None => place = layer.around,
            }
        }
        match self.files[cx.file].names.get(n) {
            Some(Def::Global(g)) => return Ok(Found::Element(Place { node: self.globals[*g].node, layer: 0 })),
            Some(_) => return error(at, format!("{n} is not a value")),
            None => {}
        }
        if let Some(e) = types::ENUMS.iter().find(|e| e.name == n) {
            return Ok(Found::Enum(e));
        }
        if let Some(s) = ["Colors", "Key", "Math"].into_iter().find(|s| *s == n) {
            return Ok(Found::Space(s));
        }
        let value = match want {
            Type::Enum(e) => e.values.iter().position(|v| *v == n).map(|i| Expr::Enum(e, i as u32)),
            Type::Color | Type::Brush => types::color(n).map(Expr::Color),
            _ => None,
        };
        if let Some(e) = value {
            let t = if *want == Type::Brush { Type::Color } else { want.clone() };
            return Ok(Found::Value(e, t));
        }
        self.function_named(n, at)
    }

    fn function_named(&self, n: &str, at: &Pos) -> Result<Found> {
        const ALL: &[&str] =
            &["abs", "ceil", "floor", "round", "clamp", "max", "min", "mod", "pow", "sin", "cos", "time-now"];
        match ALL.iter().find(|f| **f == n) {
            Some(f) => Ok(Found::Builtin(f)),
            None => error(at, format!("there is no {n} here")),
        }
    }

    fn found_prop(&self, p: Id) -> Found {
        match &self.prop(p).ty {
            Type::Callback(_) => Found::Callback(p),
            t => Found::Value(Expr::Prop(p), t.clone()),
        }
    }

    /// Something of an element or a global.
    fn member_of(&mut self, p: Place, n: &str, at: &Pos) -> Result<Found> {
        match self.member(p, n) {
            Some((Member::Prop(id), layer)) => {
                if layer != p.layer && self.prop(*id).access == Access::Own {
                    return error(at, format!("{n} is private"));
                }
                return Ok(self.found_prop(*id));
            }
            Some((Member::Function(f), layer)) => {
                if layer != p.layer && !self.functions[*f as usize].public {
                    return error(at, format!("{n} is private"));
                }
                return Ok(Found::Function(*f));
            }
            None => {}
        }
        let base = self.node(p.node).base;
        let item = |f, t: Type| Found::Value(Expr::Item(f, p.node, Vec::new(), t.clone()), t);
        Ok(match (base, n) {
            (Base::Input | Base::Keys, "focus" | "unfocus")
            | (Base::Input, "select-all")
            | (Base::Popup, "show" | "close") => Found::ElementMethod(name(n), p.node),
            (Base::Popup, "is-shown") => {
                let popup = self.node(p.node).which as usize;
                let open = match self.popups[popup].open {
                    Some(p) => p,
                    None => {
                        let (inst, anchor) = (self.popups[popup].inst, self.popups[popup].anchor);
                        let number = self.inst(self.trees[self.popups[popup].tree as usize].inst).number;
                        let p = self.add_prop("is-shown", Type::Bool, anchor, inst, (number, "popup"));
                        self.prop_mut(p).given = true;
                        self.popups[popup].open = Some(p);
                        p
                    }
                };
                self.found_prop(open)
            }
            (Base::Text | Base::Input, "letter-sizes") => item(func::LETTER_SIZES, structure("FontMetrics")),
            (Base::Global, _) => return error(at, format!("it has no {n}")),
            (_, "window-position") => item(func::WINDOW_POSITION, structure("Point")),
            _ => match self.own(p.node, n) {
                Some(p) => self.found_prop(p),
                None => return error(at, format!("{base:?} has no {n}")),
            },
        })
    }

    /// Something of a value.
    fn member_of_value(&mut self, e: Expr, t: Type, n: &str, at: &Pos) -> Result<Found> {
        let value = |f, t: Type| Ok(Found::Value(Expr::Func(f, vec![e.clone()], t.clone()), t));
        match (&t, n) {
            (Type::Struct(_), _) => {
                if let Some((i, f)) = t.field(n) {
                    return Ok(Found::Value(Expr::Field(Box::new(e), i as u32, f.clone()), f));
                }
            }
            (Type::String, "blank") => return value(func::BLANK, Type::Bool),
            (Type::String, "letters") => return value(func::LETTERS, Type::Int),
            (Type::Array(_), "length") => return value(func::ARRAY_LENGTH, Type::Int),
            (Type::Image, "width" | "height") => {
                let size = structure("ImageSize");
                let i = (n == "width") as u32;
                let size = Expr::Func(func::IMAGE_SIZE, vec![e], size);
                return Ok(Found::Value(Expr::Field(Box::new(size), i, Type::Int), Type::Int));
            }
            (Type::Color | Type::Brush, "alpha" | "blue" | "green" | "red") => {
                let e = self.convert(e, &t, &Type::Color, at)?;
                let i = ["alpha", "blue", "green", "red"].iter().position(|f| *f == n).unwrap() as u32;
                let fields = ["alpha", "blue", "green", "red"].map(|f| (f, Type::Int)).to_vec();
                let ty = Type::Struct(Rc::new(Struct { name: "Rgba", fields }));
                let rgba = Expr::Func(func::RGBA, vec![e], ty);
                return Ok(Found::Value(Expr::Field(Box::new(rgba), i, Type::Int), Type::Int));
            }
            (Type::String, "as-number" | "is-number" | "in-capitals")
            | (Type::Color | Type::Brush, "lighter" | "deeper" | "faded" | "with-opacity" | "mix")
            | (Type::Int | Type::Float, "with-decimals") => return Ok(Found::Method(name(n), e, t)),
            _ => {}
        }
        error(at, format!("{t} has no {n}"))
    }

    fn call(&mut self, cx: &mut Cx, f: &parse::Expr, args: &[parse::Expr], want: &Type, at: &Pos) -> Result<Typed> {
        let count = |n: usize| match args.len() == n {
            true => Ok(()),
            false => error(at, format!("it takes {n} values, not {}", args.len())),
        };
        match self.find(cx, f, &Type::Void)? {
            Found::Callback(p) => {
                let Type::Callback(s) = self.prop(p).ty.clone() else { unreachable!() };
                count(s.args.len())?;
                let args = args.iter().zip(&s.args).map(|(a, t)| self.typed(cx, a, t)).collect::<Result<_>>()?;
                Ok((Expr::Callback(p, args), s.result.clone()))
            }
            Found::Function(f) => {
                let x = &self.functions[f as usize];
                let (types, result) = (x.args.clone(), x.result.clone());
                count(types.len())?;
                let args = args.iter().zip(&*types).map(|(a, t)| self.typed(cx, a, &t.1)).collect::<Result<_>>()?;
                Ok((Expr::Call(f, args), result))
            }
            Found::Builtin(f) => self.builtin(cx, f, args, want, at),
            Found::Method(f, e, t) => {
                let mut one = |ty: &Type| -> Result<Expr> {
                    count(1)?;
                    self.typed(cx, &args[0], ty)
                };
                let shade = match f {
                    "lighter" => func::LIGHTER,
                    "deeper" => func::DEEPER,
                    "faded" => func::FADED,
                    "with-opacity" => func::WITH_OPACITY,
                    "with-decimals" => {
                        let digits = one(&Type::Int)?;
                        return Ok((Expr::Func(func::WITH_DECIMALS, vec![e, digits], Type::String), Type::String));
                    }
                    "mix" => {
                        count(2)?;
                        let e = self.convert(e, &t, &Type::Color, at)?;
                        let other = self.typed(cx, &args[0], &Type::Color)?;
                        let part = self.typed(cx, &args[1], &Type::Float)?;
                        return Ok((Expr::Func(func::MIX, vec![e, other, part], Type::Color), Type::Color));
                    }
                    f => {
                        count(0)?;
                        let (k, t) = match f {
                            "as-number" => (func::AS_NUMBER, Type::Float),
                            "is-number" => (func::IS_NUMBER, Type::Bool),
                            _ => (func::IN_CAPITALS, Type::String),
                        };
                        return Ok((Expr::Func(k, vec![e], t.clone()), t));
                    }
                };
                let by = one(&Type::Float)?;
                Ok((Expr::Func(shade, vec![e, by], Type::Brush), Type::Brush))
            }
            Found::ElementMethod(f, node) => {
                count(0)?;
                let popup = self.node(node).which;
                let e = match f {
                    "show" => Expr::Show(popup),
                    "close" => Expr::Close(popup),
                    "focus" => Expr::Item(func::SET_FOCUS, node, Vec::new(), Type::Void),
                    "unfocus" => Expr::Item(func::UNFOCUS, node, Vec::new(), Type::Void),
                    _ => Expr::Item(func::SELECT_ALL, node, Vec::new(), Type::Void),
                };
                Ok((e, Type::Void))
            }
            _ => error(at, "this is not a function"),
        }
    }

    fn builtin(&mut self, cx: &mut Cx, f: Name, args: &[parse::Expr], want: &Type, at: &Pos) -> Result<Typed> {
        let count = |least: usize, most: usize| match (least..=most).contains(&args.len()) {
            true => Ok(()),
            false => error(at, format!("{f} does not take {} values", args.len())),
        };
        let simple = |k, e: Vec<Expr>, t: Type| Ok((Expr::Func(k, e, t.clone()), t));
        // Of the unit of what is given.
        let same = |k, e: Vec<Expr>, t: Type| {
            let r = Expr::Func(k, e, Type::Float);
            if t == Type::Float { Ok((r, t)) } else { Ok((Expr::Cast(Box::new(r), t.clone()), t)) }
        };
        match f {
            "min" | "max" | "mod" | "clamp" => {
                match f {
                    "mod" => count(2, 2)?,
                    "clamp" => count(3, 3)?,
                    _ => count(2, usize::MAX)?,
                }
                let mut all = Vec::new();
                for a in args {
                    all.push(self.expr(cx, a, want)?);
                }
                let mut t = all[0].1.clone();
                for (_, x) in &all[1..] {
                    t = match common(&t, x) {
                        _ if f == "clamp" => t,
                        Some(t) => t,
                        None => return error(at, format!("{f} of {t} and {x}")),
                    };
                }
                if !t.is_number() {
                    return error(at, format!("{f} of {t}"));
                }
                let mut values = Vec::new();
                for ((e, x), a) in all.into_iter().zip(args) {
                    values.push(self.convert(e, &x, &t, &a.at)?);
                }
                let two = |max, a, b| Expr::MinMax(max, t.clone(), Box::new([a, b]));
                let mut values = values.into_iter();
                let mut next = || values.next().expect("counted");
                match f {
                    "mod" => same(func::MOD, vec![next(), next()], t),
                    "clamp" => {
                        let (x, least, most) = (next(), next(), next());
                        Ok((two(true, least, two(false, x, most)), t))
                    }
                    f => {
                        let first = next();
                        Ok((values.fold(first, |a, b| two(f == "max", a, b)), t))
                    }
                }
            }
            "abs" => {
                count(1, 1)?;
                let (e, t) = self.expr(cx, &args[0], want)?;
                if !t.is_number() {
                    return error(at, format!("abs of {t}"));
                }
                let t = if t == Type::Int { Type::Float } else { t };
                same(func::ABS, vec![e], t)
            }
            "time-now" => {
                count(0, 0)?;
                simple(func::TIME_NOW, Vec::new(), Type::Duration)
            }
            "pow" => {
                count(2, 2)?;
                let (a, b) = (self.typed(cx, &args[0], &Type::Float)?, self.typed(cx, &args[1], &Type::Float)?);
                simple(func::POW, vec![a, b], Type::Float)
            }
            _ => {
                count(1, 1)?;
                let (k, from, to) = match f {
                    "ceil" => (func::CEIL, Type::Float, Type::Int),
                    "floor" => (func::FLOOR, Type::Float, Type::Int),
                    "round" => (func::ROUND, Type::Float, Type::Int),
                    "sin" => (func::SIN, Type::Angle, Type::Float),
                    _ => (func::COS, Type::Angle, Type::Float),
                };
                let e = self.typed(cx, &args[0], &from)?;
                simple(k, vec![e], to)
            }
        }
    }

    /// The type of a resolved expression.
    pub fn type_of(&self, e: &Expr) -> Type {
        use Expr::*;
        match e {
            Num(_) => Type::Float,
            Str(_) | Text(..) => Type::String,
            Bool(_) | Not(_) => Type::Bool,
            Color(_) => Type::Color,
            Enum(e, _) => Type::Enum(e),
            Prop(p) => self.prop(*p).ty.clone(),
            Arg(_, t) | Local(_, t) | Field(_, _, t) | Index(_, _, t) | Cast(_, t) => t.clone(),
            Func(_, _, t) | Item(_, _, _, t) | Binary(_, _, _, t) | Struct(t, _) | MinMax(_, t, _) => t.clone(),
            Block(v) => v.last().map_or(Type::Void, |e| self.type_of(e)),
            Callback(p, _) => match &self.prop(*p).ty {
                Type::Callback(s) => s.result.clone(),
                _ => Type::Void,
            },
            Call(f, _) => self.functions[*f as usize].result.clone(),
            Neg(e) => self.type_of(e),
            Image(_) => Type::Image,
            If(v) => self.type_of(&v[2]),
            Array(t, _) => Type::Array(Rc::new(t.clone())),
            Linear(..) | Radial(..) => Type::Brush,
            Path(_) => Type::Path,
            Room(_) | RoomAlong(..) | RoomAcross(..) | RoomMeasured(..) => Type::Room,
            Share(..) => Type::Places,
            Placed(..) | PlacedRow(..) => Type::Length,
            Void | Let(..) | Set(..) | Show(_) | Close(_) => Type::Void,
        }
    }

    pub fn is_global(&self, p: Id) -> bool {
        matches!(self.inst(self.prop(p).inst).home, Home::Global(_))
    }
}

fn block_of(mut all: Vec<Expr>) -> Expr {
    match all.len() {
        0 => Expr::Void,
        1 => all.pop().unwrap(),
        _ => Expr::Block(all),
    }
}

/// Whether some `return` is inside.
fn returns(list: &[Stmt]) -> bool {
    let inside = |e: &parse::Expr| matches!(&e.kind, Kind::Block(l) if returns(l));
    list.iter().any(|s| match s {
        Stmt::Return(..) => true,
        Stmt::If(_, a, b) => inside(a) || b.as_ref().is_some_and(inside),
        _ => false,
    })
}

fn cx_at(s: &Stmt) -> Pos {
    match s {
        Stmt::Value(e) | Stmt::Let(_, _, e) | Stmt::Assign(_, e, _) | Stmt::If(e, ..) => e.at.clone(),
        Stmt::Return(_, at) => at.clone(),
    }
}

/// The type both can be: `a` wins when it can.
fn common(a: &Type, b: &Type) -> Option<Type> {
    use Type::*;
    Some(match (a, b) {
        (a, b) if a == b => a.clone(),
        (Struct(x), Struct(y)) => {
            let mut fields = x.fields.clone();
            for (n, t) in &y.fields {
                match fields.iter_mut().find(|f| f.0 == *n) {
                    Some(f) => f.1 = common(&f.1, t)?,
                    None => fields.push((n, t.clone())),
                }
            }
            fields.sort_by_key(|f| f.0);
            let same = |s: &Rc<types::Struct>| !s.name.is_empty() && s.fields == fields;
            match (same(x), same(y)) {
                (true, _) => a.clone(),
                (_, true) => b.clone(),
                _ => Struct(Rc::new(types::Struct { name: "", fields })),
            }
        }
        (Array(x), Array(y)) => match (&**x, &**y) {
            (Void, _) => b.clone(),
            (_, Void) => a.clone(),
            (x, y) => Array(Rc::new(common(x, y)?)),
        },
        (Color, Brush) | (Brush, Color) => Brush,
        (Float, Int) | (Int, Float) => Float,
        (a, b) if a.converts(b) => b.clone(),
        (a, b) if b.converts(a) => a.clone(),
        // A 0 of no unit is found out when it is converted.
        (Float | Int, b) if b.unit().is_some() => b.clone(),
        (a, Float | Int) if a.unit().is_some() => a.clone(),
        _ => return None,
    })
}

/// What something of a type is before anyone gives it a value.
pub fn default(t: &Type) -> Expr {
    match t {
        Type::Bool => Expr::Bool(false),
        Type::String => Expr::Str(""),
        Type::Color | Type::Brush => Expr::Color(0),
        Type::Image => Expr::Image(0),
        Type::Array(t) => Expr::Array((**t).clone(), Vec::new()),
        Type::Struct(s) => Expr::Struct(t.clone(), s.fields.iter().map(|f| default(&f.1)).collect()),
        Type::Enum(e) => Expr::Enum(e, 0),
        Type::Room => Expr::Room(Box::new([0.0, 0.0, f32::MAX as f64, 0.0].map(Expr::Num))),
        Type::Void | Type::Path | Type::Model | Type::Places | Type::Callback(_) => Expr::Void,
        _ => num(0.0),
    }
}

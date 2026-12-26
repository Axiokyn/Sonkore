// SPDX-License-Identifier: GPL-3.0-or-later
//! Reads a design file: components, globals, structures and imports.

use crate::lex::{Piece, Pos, Result, Token, Unit, Word, error, lex};
use std::rc::Rc;

#[derive(Debug, Clone)]
pub struct Expr {
    pub kind: Kind,
    pub at: Pos,
}

#[derive(Debug, Clone)]
pub enum Kind {
    Number(f64, Unit),
    Text(String),
    /// A text with values inside.
    Template(Vec<Part>),
    Color(u32),
    Name(String),
    Member(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    Call(Box<Expr>, Vec<Expr>),
    Unary(char, Box<Expr>),
    /// `L` and `G` are `<=` and `>=`, `=` is `==`, `!` is `!=`.
    Binary(char, Box<Expr>, Box<Expr>),
    Choice(Box<Expr>, Box<Expr>, Box<Expr>),
    Object(Vec<(String, Expr)>),
    Array(Vec<Expr>),
    Tr(Rc<Tr>),
    Image(String),
    Linear(Box<Expr>, Vec<(Expr, Expr)>),
    /// Radius and centre.
    Radial(Box<[Expr; 3]>, Vec<(Expr, Expr)>),
    Block(Vec<Stmt>),
}

#[derive(Debug, Clone)]
pub enum Part {
    Text(String),
    Code(Expr),
}

#[derive(Debug)]
pub struct Tr {
    pub context: Option<String>,
    pub text: String,
    pub args: Vec<Expr>,
}

#[derive(Debug, Clone)]
pub enum Stmt {
    Value(Expr),
    Let(String, Option<TypeName>, Expr),
    /// The sign is `=` or the operation of `+=`.
    Assign(char, Expr, Expr),
    If(Expr, Expr, Option<Expr>),
    Return(Option<Expr>, Pos),
}

#[derive(Debug, Clone)]
pub enum TypeName {
    Name(String, Pos),
    Array(Box<TypeName>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Access {
    /// Nobody else sees it.
    Own,
    /// From outside.
    Given,
    /// To the outside.
    Shown,
    Shared,
}

#[derive(Debug)]
pub struct Property {
    pub name: String,
    pub ty: TypeName,
    pub access: Access,
    pub at: Pos,
}

#[derive(Debug)]
pub struct Function {
    pub name: String,
    pub args: Vec<(String, TypeName)>,
    pub result: Option<TypeName>,
    /// Functions have it, callbacks do not.
    pub body: Option<Rc<Expr>>,
    pub public: bool,
    pub at: Pos,
}

#[derive(Debug)]
pub struct Binding {
    pub name: String,
    pub value: Rc<Expr>,
    /// Names of the arguments, for a callback's code.
    pub args: Vec<String>,
    pub two_way: bool,
    pub at: Pos,
}

#[derive(Debug)]
pub struct Animate {
    pub names: Vec<String>,
    pub fields: Vec<(String, Rc<Expr>)>,
    pub at: Pos,
}

#[derive(Debug)]
pub struct Element {
    pub id: String,
    pub base: String,
    pub at: Pos,
    pub properties: Vec<Property>,
    pub functions: Vec<Function>,
    pub bindings: Vec<Binding>,
    pub animations: Vec<Animate>,
    pub inits: Vec<Rc<Expr>>,
    pub changes: Vec<(String, Rc<Expr>, Pos)>,
    pub children: Vec<Child>,
}

#[derive(Debug)]
pub enum Child {
    Element(Rc<Element>),
    If(Rc<Expr>, Rc<Element>),
    For {
        item: String,
        index: String,
        model: Rc<Expr>,
        element: Rc<Element>,
    },
    /// Where the children given to the component go.
    Children(Pos),
}

#[derive(Debug)]
pub struct Component {
    pub name: String,
    pub global: bool,
    pub exported: bool,
    pub root: Rc<Element>,
}

#[derive(Debug)]
pub struct Struct {
    pub name: String,
    pub exported: bool,
    pub fields: Vec<(String, TypeName)>,
}

#[derive(Debug, Default)]
pub struct File {
    /// Names, as they are there and here, and the file.
    pub imports: Vec<(Vec<(String, String)>, String, Pos)>,
    pub fonts: Vec<(String, Pos)>,
    pub components: Vec<Rc<Component>>,
    pub structs: Vec<Struct>,
    /// `export { A as B }`, and the file they come from if it is another.
    pub exports: Vec<(String, String, Option<String>, Pos)>,
}

struct Parser {
    tokens: Vec<Token>,
    i: usize,
}

pub fn parse(text: &str, file: &str) -> Result<File> {
    Parser { tokens: lex(text, file)?, i: 0 }.file()
}

impl Parser {
    fn word(&self) -> &Word {
        &self.tokens[self.i].word
    }

    fn after(&self, n: usize) -> &Word {
        &self.tokens[(self.i + n).min(self.tokens.len() - 1)].word
    }

    fn at(&self) -> Pos {
        self.tokens[self.i].at.clone()
    }

    fn step(&mut self) {
        self.i = (self.i + 1).min(self.tokens.len() - 1);
    }

    fn is(&self, sign: &str) -> bool {
        matches!(self.word(), Word::Sign(s) if *s == sign)
    }

    fn is_name(&self, name: &str) -> bool {
        matches!(self.word(), Word::Name(n) if n == name)
    }

    /// Whether the word `n` places ahead is `sign`.
    fn then(&self, n: usize, sign: &str) -> bool {
        matches!(self.after(n), Word::Sign(s) if *s == sign)
    }

    fn eat(&mut self, sign: &str) -> bool {
        let yes = self.is(sign);
        if yes {
            self.step();
        }
        yes
    }

    fn eat_name(&mut self, name: &str) -> bool {
        let yes = self.is_name(name);
        if yes {
            self.step();
        }
        yes
    }

    fn wanted<T>(&self, what: &str) -> Result<T> {
        let found = match self.word() {
            Word::Name(n) => format!("“{n}”"),
            Word::Sign(s) => format!("“{s}”"),
            Word::Number(..) => "a number".into(),
            Word::Text(_) => "a text".into(),
            Word::Color(_) => "a colour".into(),
            Word::End => "the end".into(),
        };
        error(&self.at(), format!("{what} was expected, not {found}"))
    }

    fn want(&mut self, sign: &str) -> Result<()> {
        if self.eat(sign) { Ok(()) } else { self.wanted(&format!("“{sign}”")) }
    }

    fn name(&mut self) -> Result<String> {
        match self.word() {
            Word::Name(n) => {
                let n = n.clone();
                self.step();
                Ok(n)
            }
            _ => self.wanted("a name"),
        }
    }

    fn plain_text(&mut self) -> Result<String> {
        match self.word() {
            Word::Text(p) => match &p[..] {
                [Piece::Text(t)] => {
                    let t = t.clone();
                    self.step();
                    Ok(t)
                }
                _ => self.wanted("a text without values"),
            },
            _ => self.wanted("a text"),
        }
    }

    fn file(&mut self) -> Result<File> {
        let mut f = File::default();
        while *self.word() != Word::End {
            let exported = self.eat_name("export");
            if exported && self.is("{") {
                let at = self.at();
                let names = self.names()?;
                let from = if self.eat_name("from") { Some(self.plain_text()?) } else { None };
                self.eat(";");
                f.exports.extend(names.into_iter().map(|(n, to)| (n, to, from.clone(), at.clone())));
            } else if self.eat_name("import") {
                let at = self.at();
                if self.is("{") {
                    let names = self.names()?;
                    if !self.eat_name("from") {
                        return self.wanted("“from”");
                    }
                    f.imports.push((names, self.plain_text()?, at));
                } else {
                    f.fonts.push((self.plain_text()?, at));
                }
                self.want(";")?;
            } else if self.eat_name("struct") {
                let name = self.name()?;
                f.structs.push(Struct { name, exported, fields: self.fields()? });
            } else if self.eat_name("global") {
                f.components.push(self.component(true, exported)?);
            } else if self.eat_name("component") {
                f.components.push(self.component(false, exported)?);
            } else {
                return self.wanted("a component, a global, a structure or an import");
            }
        }
        Ok(f)
    }

    /// `{ A, B as C }`
    fn names(&mut self) -> Result<Vec<(String, String)>> {
        self.want("{")?;
        let mut names = Vec::new();
        while !self.eat("}") {
            let n = self.name()?;
            let to = if self.eat_name("as") { self.name()? } else { n.clone() };
            names.push((n, to));
            if !self.eat(",") && !self.is("}") {
                return self.wanted("“,”");
            }
        }
        Ok(names)
    }

    fn fields(&mut self) -> Result<Vec<(String, TypeName)>> {
        self.want("{")?;
        let mut fields = Vec::new();
        while !self.eat("}") {
            let n = self.name()?;
            self.want(":")?;
            fields.push((n, self.type_name()?));
            if !self.eat(",") && !self.is("}") {
                return self.wanted("“,”");
            }
        }
        Ok(fields)
    }

    fn component(&mut self, global: bool, exported: bool) -> Result<Rc<Component>> {
        let at = self.at();
        let name = self.name()?;
        let base = if !global && self.eat_name("is") { self.name()? } else { String::new() };
        let root = Rc::new(self.element(String::new(), base, at)?);
        Ok(Rc::new(Component { name, global, exported, root }))
    }

    fn type_name(&mut self) -> Result<TypeName> {
        if self.eat("[") {
            let t = self.type_name()?;
            self.want("]")?;
            return Ok(TypeName::Array(Box::new(t)));
        }
        let at = self.at();
        Ok(TypeName::Name(self.name()?, at))
    }

    /// From the opening brace.
    fn element(&mut self, id: String, base: String, at: Pos) -> Result<Element> {
        self.want("{")?;
        let mut e = Element {
            id,
            base,
            at,
            properties: Vec::new(),
            functions: Vec::new(),
            bindings: Vec::new(),
            animations: Vec::new(),
            inits: Vec::new(),
            changes: Vec::new(),
            children: Vec::new(),
        };
        while !self.eat("}") {
            self.member(&mut e)?;
        }
        Ok(e)
    }

    fn member(&mut self, e: &mut Element) -> Result<()> {
        let at = self.at();
        if self.eat("@") {
            if self.eat_name("inside") {
                e.children.push(Child::Children(at));
                return Ok(());
            }
            return self.wanted("“inside”");
        }
        let Word::Name(name) = self.word().clone() else { return self.wanted("a property, a callback or an element") };
        let next_is_name = matches!(self.after(1), Word::Name(_));
        match name.as_str() {
            "given" | "shown" | "shared" | "own" if self.then(1, "<") => self.property(e),
            "callback" if next_is_name => {
                self.step();
                let name = self.name()?;
                if self.eat("<->") {
                    return error(&at, "a callback that is another one is not supported");
                }
                let args = if self.is("(") { self.arguments()? } else { Vec::new() };
                let result = if self.eat("->") { Some(self.type_name()?) } else { None };
                self.want(";")?;
                e.functions.push(Function { name, args, result, body: None, public: true, at });
                Ok(())
            }
            "pure" | "public" | "protected" | "function" if next_is_name => {
                let mut public = false;
                loop {
                    let w = self.name()?;
                    match w.as_str() {
                        "public" => public = true,
                        "pure" | "protected" => {}
                        "function" => break,
                        "callback" => {
                            let name = self.name()?;
                            let args = if self.is("(") { self.arguments()? } else { Vec::new() };
                            let result = if self.eat("->") { Some(self.type_name()?) } else { None };
                            self.want(";")?;
                            e.functions.push(Function { name, args, result, body: None, public: true, at });
                            return Ok(());
                        }
                        _ => return error(&at, "“function” was expected"),
                    }
                }
                let name = self.name()?;
                let args = self.arguments()?;
                let result = if self.eat("->") { Some(self.type_name()?) } else { None };
                let body = Some(Rc::new(self.block()?));
                e.functions.push(Function { name, args, result, body, public, at });
                Ok(())
            }
            "animate" if next_is_name => {
                self.step();
                let mut names = vec![self.name()?];
                while self.eat(",") {
                    names.push(self.name()?);
                }
                self.want("{")?;
                let mut fields = Vec::new();
                while !self.eat("}") {
                    let n = self.name()?;
                    self.want(":")?;
                    fields.push((n, Rc::new(self.expression()?)));
                    self.want(";")?;
                }
                e.animations.push(Animate { names, fields, at });
                Ok(())
            }
            "init" if self.then(1, "=>") => {
                self.step();
                self.step();
                e.inits.push(Rc::new(self.code()?));
                Ok(())
            }
            "changed" if next_is_name => {
                self.step();
                let n = self.name()?;
                self.want("=>")?;
                e.changes.push((n, Rc::new(self.code()?), at));
                Ok(())
            }
            "if" => {
                self.step();
                let condition = Rc::new(self.expression()?);
                self.want(":")?;
                e.children.push(Child::If(condition, self.child()?));
                Ok(())
            }
            "for" => {
                self.step();
                let item = if self.is("[") { String::new() } else { self.name()? };
                let index = if self.eat("[") {
                    let n = self.name()?;
                    self.want("]")?;
                    n
                } else {
                    String::new()
                };
                if !self.eat_name("in") {
                    return self.wanted("“in”");
                }
                let model = Rc::new(self.expression()?);
                self.want(":")?;
                e.children.push(Child::For { item, index, model, element: self.child()? });
                Ok(())
            }
            "states" | "transitions" => error(&at, format!("“{name}” is not supported")),
            _ if self.then(1, ":=") || self.then(1, "{") => {
                e.children.push(Child::Element(self.child()?));
                Ok(())
            }
            _ if self.then(1, ":") => {
                self.step();
                self.step();
                let value = Rc::new(self.value()?);
                e.bindings.push(Binding { name, value, args: Vec::new(), two_way: false, at });
                Ok(())
            }
            _ if self.then(1, "<->") => {
                self.step();
                self.step();
                let value = Rc::new(self.expression()?);
                self.want(";")?;
                e.bindings.push(Binding { name, value, args: Vec::new(), two_way: true, at });
                Ok(())
            }
            _ if self.then(1, "=>") || self.then(1, "(") => {
                self.step();
                let mut args = Vec::new();
                if self.eat("(") {
                    while !self.eat(")") {
                        args.push(self.name()?);
                        if !self.eat(",") && !self.is(")") {
                            return self.wanted("“,”");
                        }
                    }
                }
                self.want("=>")?;
                let value = Rc::new(self.code()?);
                e.bindings.push(Binding { name, value, args, two_way: false, at });
                Ok(())
            }
            _ => {
                self.step();
                self.wanted("“:”, “=>” or “{”")
            }
        }
    }

    fn arguments(&mut self) -> Result<Vec<(String, TypeName)>> {
        self.want("(")?;
        let mut args = Vec::new();
        while !self.eat(")") {
            if matches!(self.word(), Word::Name(_)) && self.then(1, ":") {
                let n = self.name()?;
                self.step();
                args.push((n, self.type_name()?));
            } else {
                args.push((String::new(), self.type_name()?));
            }
            if !self.eat(",") && !self.is(")") {
                return self.wanted("“,”");
            }
        }
        Ok(args)
    }

    fn property(&mut self, e: &mut Element) -> Result<()> {
        let access = match self.name()?.as_str() {
            "given" => Access::Given,
            "shown" => Access::Shown,
            "shared" => Access::Shared,
            _ => Access::Own,
        };
        self.want("<")?;
        let ty = self.type_name()?;
        self.want(">")?;
        let at = self.at();
        let name = self.name()?;
        if self.eat(":") {
            let value = Rc::new(self.value()?);
            e.bindings.push(Binding { name: name.clone(), value, args: Vec::new(), two_way: false, at: at.clone() });
        } else if self.eat("<->") {
            let value = Rc::new(self.expression()?);
            self.want(";")?;
            e.bindings.push(Binding { name: name.clone(), value, args: Vec::new(), two_way: true, at: at.clone() });
        } else {
            self.want(";")?;
        }
        e.properties.push(Property { name, ty, access, at });
        Ok(())
    }

    fn child(&mut self) -> Result<Rc<Element>> {
        let at = self.at();
        let mut base = self.name()?;
        let mut id = String::new();
        if self.eat(":=") {
            id = std::mem::replace(&mut base, self.name()?);
        }
        Ok(Rc::new(self.element(id, base, at)?))
    }

    /// What follows `:`: an expression and `;`, or a block.
    fn value(&mut self) -> Result<Expr> {
        if self.is("{") && !(matches!(self.after(1), Word::Name(_)) && self.then(2, ":")) && !self.then(1, "}") {
            let b = self.block()?;
            self.eat(";");
            return Ok(b);
        }
        let e = self.expression()?;
        self.want(";")?;
        Ok(e)
    }

    /// What follows `=>`.
    fn code(&mut self) -> Result<Expr> {
        if self.is("{") {
            let b = self.block()?;
            self.eat(";");
            return Ok(b);
        }
        let at = self.at();
        let s = self.statement()?;
        Ok(Expr { kind: Kind::Block(vec![s]), at })
    }

    fn block(&mut self) -> Result<Expr> {
        let at = self.at();
        self.want("{")?;
        let mut list = Vec::new();
        while !self.eat("}") {
            if self.eat(";") {
                continue;
            }
            list.push(self.statement()?);
        }
        Ok(Expr { kind: Kind::Block(list), at })
    }

    /// With its `;`, which the last one of a block may leave out.
    fn statement(&mut self) -> Result<Stmt> {
        let at = self.at();
        if self.is_name("if") && !self.then(1, ".") {
            return self.condition();
        }
        let s = if self.is_name("let") && matches!(self.after(1), Word::Name(_)) {
            self.step();
            let n = self.name()?;
            let ty = if self.eat(":") { Some(self.type_name()?) } else { None };
            self.want("=")?;
            Stmt::Let(n, ty, self.expression()?)
        } else if self.eat_name("return") {
            let v = if self.is(";") || self.is("}") { None } else { Some(self.expression()?) };
            Stmt::Return(v, at)
        } else {
            let e = self.expression()?;
            let op = ["=", "+=", "-=", "*=", "/="].into_iter().find(|s| self.is(s));
            match op {
                Some(op) => {
                    self.step();
                    Stmt::Assign(op.chars().next().unwrap(), e, self.expression()?)
                }
                None => Stmt::Value(e),
            }
        };
        if !self.eat(";") && !self.is("}") {
            return self.wanted("“;”");
        }
        Ok(s)
    }

    fn condition(&mut self) -> Result<Stmt> {
        self.step();
        let c = self.expression()?;
        let yes = self.block()?;
        let no = if self.eat_name("else") {
            Some(if self.is_name("if") {
                let at = self.at();
                Expr { kind: Kind::Block(vec![self.condition()?]), at }
            } else {
                self.block()?
            })
        } else {
            None
        };
        Ok(Stmt::If(c, yes, no))
    }

    pub fn expression(&mut self) -> Result<Expr> {
        let at = self.at();
        let c = self.binary(0)?;
        if self.eat("?") {
            let a = self.expression()?;
            self.want(":")?;
            let b = self.expression()?;
            return Ok(Expr { kind: Kind::Choice(Box::new(c), Box::new(a), Box::new(b)), at });
        }
        Ok(c)
    }

    fn operator(&self) -> Option<(char, u8)> {
        let Word::Sign(s) = self.word() else { return None };
        Some(match *s {
            "&&" => ('&', 1),
            "||" => ('|', 1),
            "==" => ('=', 2),
            "!=" => ('!', 2),
            "<" => ('<', 2),
            ">" => ('>', 2),
            "<=" => ('L', 2),
            ">=" => ('G', 2),
            "+" => ('+', 3),
            "-" => ('-', 3),
            "*" => ('*', 4),
            "/" => ('/', 4),
            _ => return None,
        })
    }

    fn binary(&mut self, above: u8) -> Result<Expr> {
        let at = self.at();
        let mut a = self.unary()?;
        let mut before = None;
        while let Some((op, level)) = self.operator() {
            if level <= above {
                break;
            }
            // As the language asks: `a && b || c` and `a == b == c` need parentheses.
            if matches!(before, Some((o, 1)) if level == 1 && o != op) || matches!(before, Some((_, 2)) if level == 2) {
                return error(&self.at(), "use parentheses to say which goes first");
            }
            before = Some((op, level));
            self.step();
            let b = self.binary(level)?;
            a = Expr { kind: Kind::Binary(op, Box::new(a), Box::new(b)), at: at.clone() };
        }
        Ok(a)
    }

    fn unary(&mut self) -> Result<Expr> {
        let at = self.at();
        for (s, c) in [("-", '-'), ("+", '+'), ("!", '!')] {
            if self.eat(s) {
                return Ok(Expr { kind: Kind::Unary(c, Box::new(self.unary()?)), at });
            }
        }
        let mut e = self.primary()?;
        loop {
            let at = self.at();
            let kind = if self.eat(".") {
                Kind::Member(Box::new(e), self.name()?)
            } else if self.eat("[") {
                let i = self.expression()?;
                self.want("]")?;
                Kind::Index(Box::new(e), Box::new(i))
            } else if self.eat("(") {
                Kind::Call(Box::new(e), self.list(")")?)
            } else {
                return Ok(e);
            };
            e = Expr { kind, at };
        }
    }

    /// Expressions with commas between them, up to `end`.
    fn list(&mut self, end: &str) -> Result<Vec<Expr>> {
        let mut v = Vec::new();
        while !self.eat(end) {
            v.push(self.expression()?);
            if !self.eat(",") && !self.is(end) {
                return self.wanted(&format!("“,” or “{end}”"));
            }
        }
        Ok(v)
    }

    fn primary(&mut self) -> Result<Expr> {
        let at = self.at();
        let kind = match self.word().clone() {
            Word::Number(n, u) => {
                self.step();
                Kind::Number(n, u)
            }
            Word::Color(c) => {
                self.step();
                Kind::Color(c)
            }
            Word::Name(n) => {
                self.step();
                Kind::Name(n)
            }
            Word::Text(pieces) => {
                self.step();
                match &pieces[..] {
                    [Piece::Text(t)] => Kind::Text(t.clone()),
                    _ => {
                        let part = |p: Piece| match p {
                            Piece::Text(t) => Ok(Part::Text(t)),
                            Piece::Code(tokens) => {
                                let mut p = Parser { tokens, i: 0 };
                                let e = p.expression()?;
                                if *p.word() == Word::End { Ok(Part::Code(e)) } else { p.wanted("“}”") }
                            }
                        };
                        Kind::Template(pieces.into_iter().map(part).collect::<Result<_>>()?)
                    }
                }
            }
            Word::Sign("(") => {
                self.step();
                let e = self.expression()?;
                self.want(")")?;
                return Ok(e);
            }
            Word::Sign("[") => {
                self.step();
                Kind::Array(self.list("]")?)
            }
            Word::Sign("{") => {
                self.step();
                let mut fields = Vec::new();
                while !self.eat("}") {
                    let n = self.name()?;
                    self.want(":")?;
                    fields.push((n, self.expression()?));
                    if !self.eat(",") && !self.is("}") {
                        return self.wanted("“,”");
                    }
                }
                Kind::Object(fields)
            }
            Word::Sign("@") => {
                self.step();
                return self.special(at);
            }
            _ => return self.wanted("a value"),
        };
        Ok(Expr { kind, at })
    }

    /// After the `@`.
    fn special(&mut self, at: Pos) -> Result<Expr> {
        let what = self.name()?;
        self.want("(")?;
        let kind = match what.as_str() {
            "picture" => {
                let path = self.plain_text()?;
                self.want(")")?;
                Kind::Image(path)
            }
            "say" => {
                let mut text = self.plain_text()?;
                let mut context = None;
                if self.eat("=>") {
                    context = Some(std::mem::replace(&mut text, self.plain_text()?));
                }
                let args = if self.eat(",") {
                    self.list(")")?
                } else {
                    self.want(")")?;
                    Vec::new()
                };
                Kind::Tr(Rc::new(Tr { context, text, args }))
            }
            "linear" => {
                let angle = self.expression()?;
                self.want(",")?;
                Kind::Linear(Box::new(angle), self.stops()?)
            }
            "radial" => {
                if !self.eat_name("circle") {
                    return self.wanted("“circle”");
                }
                let radius = self.expression()?;
                if !self.eat_name("at") {
                    return self.wanted("“at”");
                }
                let place = Box::new([radius, self.expression()?, self.expression()?]);
                self.want(",")?;
                Kind::Radial(place, self.stops()?)
            }
            w => return error(&at, format!("@{w} is not supported")),
        };
        Ok(Expr { kind, at })
    }

    fn stops(&mut self) -> Result<Vec<(Expr, Expr)>> {
        let mut stops = Vec::new();
        while !self.eat(")") {
            let color = self.expression()?;
            stops.push((color, self.expression()?));
            if !self.eat(",") && !self.is(")") {
                return self.wanted("“,”");
            }
        }
        Ok(stops)
    }
}

/// Every element of `e`, from the outside in.
pub fn walk<'a>(e: &'a Element, f: &mut dyn FnMut(&'a Element)) {
    f(e);
    for c in &e.children {
        match c {
            Child::Element(e) | Child::If(_, e) | Child::For { element: e, .. } => walk(e, f),
            Child::Children(_) => {}
        }
    }
}

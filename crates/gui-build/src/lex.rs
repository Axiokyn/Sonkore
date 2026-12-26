// SPDX-License-Identifier: GPL-3.0-or-later
//! Cuts a design file into words, numbers, texts and signs.

use std::fmt;
use std::rc::Rc;

/// Where something is written.
#[derive(Clone, Default)]
pub struct Pos {
    pub file: Rc<str>,
    pub line: u32,
    pub column: u32,
}

impl fmt::Display for Pos {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}:{}:{}", self.file, self.line, self.column)
    }
}

impl fmt::Debug for Pos {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// What is wrong with a design file, and where.
#[derive(Debug, Clone)]
pub struct Error {
    pub at: Pos,
    pub what: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}: {}", self.at, self.what)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub fn error<T>(at: &Pos, what: impl Into<String>) -> Result<T> {
    Err(Error { at: at.clone(), what: what.into() })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Unit {
    None,
    Percent,
    Px,
    Phx,
    Ms,
    Seconds,
    Deg,
    Rad,
}

/// A piece of a text: as written, or the code between `\{` and `}`.
#[derive(Clone, PartialEq, Debug)]
pub enum Piece {
    Text(String),
    Code(Vec<Token>),
}

#[derive(Clone, PartialEq, Debug)]
pub enum Word {
    /// With `-` for `_`, as names are compared.
    Name(String),
    Number(f64, Unit),
    Text(Vec<Piece>),
    /// 0xAARRGGBB
    Color(u32),
    Sign(&'static str),
    End,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub word: Word,
    pub at: Pos,
}

impl PartialEq for Token {
    fn eq(&self, other: &Self) -> bool {
        self.word == other.word
    }
}

/// The longest ones first.
const SIGNS: &[&str] = &[
    "<->", ":=", "=>", "->", "<=", ">=", "==", "!=", "+=", "-=", "*=", "/=", "&&", "||", "{", "}", "(", ")", "[", "]",
    ":", ";", ",", ".", "=", "<", ">", "+", "-", "*", "/", "!", "?", "@", "|",
];

struct Lexer<'a> {
    text: &'a str,
    i: usize,
    at: Pos,
}

pub fn lex(text: &str, file: &str) -> Result<Vec<Token>> {
    let mut l = Lexer { text, i: 0, at: Pos { file: file.into(), line: 1, column: 1 } };
    l.tokens(false)
}

impl Lexer<'_> {
    fn rest(&self) -> &str {
        &self.text[self.i..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.i += c.len_utf8();
        if c == '\n' {
            self.at.line += 1;
            self.at.column = 1;
        } else {
            self.at.column += 1;
        }
        Some(c)
    }

    fn skip(&mut self, n: usize) {
        let end = self.i + n;
        while self.i < end {
            self.next();
        }
    }

    fn take(&mut self, f: impl Fn(char) -> bool) -> String {
        let start = self.i;
        while self.peek().is_some_and(&f) {
            self.next();
        }
        self.text[start..self.i].to_string()
    }

    /// Up to the end or, inside a text, to the `}` that closes its code.
    fn tokens(&mut self, inside: bool) -> Result<Vec<Token>> {
        let mut out = Vec::new();
        let mut depth = 0;
        loop {
            self.take(char::is_whitespace);
            let at = self.at.clone();
            if self.rest().starts_with("//") {
                self.take(|c| c != '\n');
                continue;
            }
            if self.rest().starts_with("/*") {
                let Some(n) = self.rest().find("*/") else { return error(&at, "this comment never ends") };
                self.skip(n + 2);
                continue;
            }
            let Some(c) = self.peek() else {
                if inside {
                    return error(&at, "this text never ends");
                }
                out.push(Token { word: Word::End, at });
                return Ok(out);
            };
            let word = match c {
                'a'..='z' | 'A'..='Z' | '_' => {
                    Word::Name(self.take(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')).replace('_', "-"))
                }
                '0'..='9' => self.number(&at)?,
                '"' => {
                    self.next();
                    self.string(&at)?
                }
                '#' => {
                    self.next();
                    let digits = self.take(|c| c.is_ascii_alphanumeric());
                    match color(&digits) {
                        Some(c) => Word::Color(c),
                        None => return error(&at, format!("#{digits} is not a colour")),
                    }
                }
                _ => match SIGNS.iter().find(|s| self.rest().starts_with(**s)) {
                    Some(s) => {
                        depth += match *s {
                            "{" => 1,
                            "}" => -1,
                            _ => 0,
                        };
                        self.skip(s.len());
                        if inside && depth < 0 {
                            out.push(Token { word: Word::End, at });
                            return Ok(out);
                        }
                        Word::Sign(s)
                    }
                    None => return error(&at, format!("{c:?} means nothing here")),
                },
            };
            out.push(Token { word, at });
        }
    }

    fn number(&mut self, at: &Pos) -> Result<Word> {
        let mut digits = self.take(|c| c.is_ascii_digit());
        if self.rest().starts_with('.') && self.rest()[1..].starts_with(|c: char| c.is_ascii_digit()) {
            self.next();
            digits.push('.');
            digits += &self.take(|c| c.is_ascii_digit());
        }
        let unit = if self.peek() == Some('%') {
            self.next();
            "%".to_string()
        } else {
            self.take(|c| c.is_ascii_alphabetic())
        };
        let unit = match unit.as_str() {
            "" => Unit::None,
            "%" => Unit::Percent,
            "px" => Unit::Px,
            "phx" => Unit::Phx,
            "ms" => Unit::Ms,
            "s" => Unit::Seconds,
            "deg" => Unit::Deg,
            "rad" => Unit::Rad,
            u => return error(at, format!("the unit {u} does not exist")),
        };
        match digits.parse() {
            Ok(n) => Ok(Word::Number(n, unit)),
            Err(_) => error(at, format!("{digits} is not a number")),
        }
    }

    /// After the opening quote.
    fn string(&mut self, start: &Pos) -> Result<Word> {
        let mut pieces = Vec::new();
        let mut text = String::new();
        loop {
            let at = self.at.clone();
            match self.next() {
                Some('"') => break,
                Some('\\') => match self.next() {
                    Some('n') => text.push('\n'),
                    Some(c @ ('"' | '\\')) => text.push(c),
                    Some('{') => {
                        pieces.push(Piece::Text(std::mem::take(&mut text)));
                        pieces.push(Piece::Code(self.tokens(true)?));
                    }
                    Some('u') if self.peek() == Some('{') => {
                        self.next();
                        let digits = self.take(|c| c.is_ascii_hexdigit());
                        let c = u32::from_str_radix(&digits, 16).ok().and_then(char::from_u32);
                        match (c, self.next()) {
                            (Some(c), Some('}')) => text.push(c),
                            _ => return error(&at, "this character does not exist"),
                        }
                    }
                    _ => return error(&at, "this escape does not exist"),
                },
                Some(c) => text.push(c),
                None => return error(start, "this text never ends"),
            }
        }
        if !text.is_empty() || pieces.is_empty() {
            pieces.push(Piece::Text(text));
        }
        Ok(Word::Text(pieces))
    }
}

/// #rgb, #rgba, #rrggbb or #rrggbbaa.
fn color(s: &str) -> Option<u32> {
    let n = u32::from_str_radix(s, 16).ok()?;
    let twice = |shift: u32| (n >> shift & 15) * 17;
    Some(match s.len() {
        3 => 0xff00_0000 | twice(8) << 16 | twice(4) << 8 | twice(0),
        4 => twice(0) << 24 | twice(12) << 16 | twice(8) << 8 | twice(4),
        6 => 0xff00_0000 | n,
        8 => n >> 8 | (n & 255) << 24,
        _ => return None,
    })
}

//! The song language's syntax: a lexer and a parser to `Expr`
//!
//! A file is a list of top-level bindings, each starting with `let` at the start of a line:
//! `let name args = expr`. Inside an expression, `let x = e in body` binds locally and
//! `\x y -> e` is a function. Application is by juxtaposition (`saw 220`), and the operators,
//! loosest first, are `$` (right), `|>` (left: `x |> f` is `f x`), `<|` (right: `f <| x` is
//! `f x`), `+ -`, `* /`, then unary `-`. `--` starts a comment.

use std::fmt;
use std::rc::Rc;

/// Where something is in a source file (1-based); `src` says which file
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Pos {
    pub src: u8,
    pub line: u32,
    pub col: u32,
}

/// A mistake in a song, with where it is
#[derive(Clone, Debug)]
pub struct Error {
    pub pos: Pos,
    pub msg: String,
}

impl Error {
    pub fn new(pos: Pos, msg: impl Into<String>) -> Error {
        Error { pos, msg: msg.into() }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let file = if self.pos.src == crate::PRELUDE_SRC { "prelude " } else { "" };
        write!(f, "{file}{}:{}: {}", self.pos.line, self.pos.col, self.msg)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Ident(String),
    Str(String),
    Sym(&'static str),
    Let,
    In,
    Eof,
}

#[derive(Clone, Debug)]
struct Token {
    tok: Tok,
    pos: Pos,
}

const SYMBOLS: [&str; 15] = ["|>", "<|", "->", "$", "+", "-", "*", "/", "=", "(", ")", "[", "]", ",", "\\"];

fn lex(src: &str, src_id: u8) -> Result<Vec<Token>> {
    let chars: Vec<char> = src.chars().collect();
    let mut tokens = Vec::new();
    let (mut i, mut line, mut col) = (0, 1u32, 1u32);
    while i < chars.len() {
        let c = chars[i];
        let pos = Pos { src: src_id, line, col };
        let start = i;
        if c == '\n' {
            i += 1;
            line += 1;
            col = 1;
            continue;
        }
        if c.is_whitespace() {
            i += 1;
            col += 1;
            continue;
        }
        if c == '-' && chars.get(i + 1) == Some(&'-') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        let tok = if c.is_ascii_digit() {
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
                let mut j = i + 1;
                if j < chars.len() && (chars[j] == '-' || chars[j] == '+') {
                    j += 1;
                }
                if j < chars.len() && chars[j].is_ascii_digit() {
                    i = j;
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            let text: String = chars[start..i].iter().collect();
            match text.parse::<f64>() {
                Ok(n) if n.is_finite() => Tok::Num(n),
                Ok(_) => return Err(Error::new(pos, format!("`{text}` is too big a number"))),
                Err(_) => return Err(Error::new(pos, format!("`{text}` isn't a number"))),
            }
        } else if c.is_alphabetic() || c == '_' {
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '\'') {
                i += 1;
            }
            let text: String = chars[start..i].iter().collect();
            match text.as_str() {
                "let" => Tok::Let,
                "in" => Tok::In,
                _ => Tok::Ident(text),
            }
        } else if c == '"' {
            i += 1;
            let mut text = String::new();
            while i < chars.len() && chars[i] != '"' {
                if chars[i] == '\n' {
                    line += 1;
                }
                text.push(chars[i]);
                i += 1;
            }
            if i == chars.len() {
                return Err(Error::new(pos, "this string has no closing `\"`"));
            }
            i += 1;
            Tok::Str(text)
        } else {
            let rest: String = chars[i..(i + 2).min(chars.len())].iter().collect();
            let Some(sym) = SYMBOLS.iter().find(|s| rest.starts_with(**s)) else {
                return Err(Error::new(pos, format!("unexpected `{c}`")));
            };
            i += sym.chars().count();
            Tok::Sym(sym)
        };
        // Columns count characters on this line (strings never span lines in practice)
        col += (i - start) as u32;
        tokens.push(Token { tok, pos });
    }
    tokens.push(Token { tok: Tok::Eof, pos: Pos { src: src_id, line, col } });
    Ok(tokens)
}

/// An expression
#[derive(Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub pos: Pos,
    /// The longest chain of expressions inside it (1 for one with none)
    pub depth: u32,
}

/// Brackets (and `-`, `<|`, `$`, `let`, lambdas) inside each other, at most: the parser goes
/// that deep
const MAX_NESTING: usize = 200;
/// The deepest an expression can be (`a + b + c ...` is as deep as it's long): evaluating it,
/// and dropping it, goes that deep
pub const MAX_EXPR_DEPTH: u32 = 2_000;

#[derive(Debug)]
pub enum ExprKind {
    Num(f64),
    Str(Rc<str>),
    Var(String),
    App(Rc<Expr>, Rc<Expr>),
    /// One parameter: `\x y -> e` is `\x -> \y -> e`
    Lambda(String, Rc<Expr>),
    Let(String, Rc<Expr>, Rc<Expr>),
    List(Vec<Rc<Expr>>),
}

/// A top-level binding: `let name = value` (parameters already made into lambdas)
#[derive(Debug)]
pub struct Binding {
    pub name: String,
    pub value: Rc<Expr>,
    pub pos: Pos,
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
    /// How deep in brackets (and the like) it is
    nesting: usize,
}

/// Parses a whole file into its top-level bindings
pub fn parse(src: &str, src_id: u8) -> Result<Vec<Binding>> {
    let mut p = Parser { tokens: lex(src, src_id)?, at: 0, nesting: 0 };
    let mut bindings = Vec::new();
    while p.peek() != &Tok::Eof {
        let pos = p.pos();
        if p.peek() != &Tok::Let || pos.col != 1 {
            return Err(Error::new(pos, "expected a top-level `let` at the start of a line"));
        }
        p.at += 1;
        let (name, value) = p.binding()?;
        bindings.push(Binding { name, value, pos });
    }
    Ok(bindings)
}

fn mk(kind: ExprKind, pos: Pos) -> Rc<Expr> {
    let depth = 1 + match &kind {
        ExprKind::Num(_) | ExprKind::Str(_) | ExprKind::Var(_) => 0,
        ExprKind::App(f, x) => f.depth.max(x.depth),
        ExprKind::Lambda(_, body) => body.depth,
        ExprKind::Let(_, v, body) => v.depth.max(body.depth),
        ExprKind::List(items) => items.iter().map(|i| i.depth).max().unwrap_or(0),
    };
    Rc::new(Expr { kind, pos, depth })
}

/// An expression, if it's not too deep (made a step at a time, so it's never far over)
fn shallow(e: Rc<Expr>) -> Result<Rc<Expr>> {
    if e.depth > MAX_EXPR_DEPTH {
        return Err(Error::new(e.pos, format!("this expression is more than {MAX_EXPR_DEPTH} deep: split it up")));
    }
    Ok(e)
}

fn app(f: Rc<Expr>, x: Rc<Expr>, pos: Pos) -> Rc<Expr> {
    mk(ExprKind::App(f, x), pos)
}

fn op(name: &str, a: Rc<Expr>, b: Rc<Expr>, pos: Pos) -> Rc<Expr> {
    app(app(mk(ExprKind::Var(name.into()), pos), a, pos), b, pos)
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.tokens[self.at].tok
    }

    fn pos(&self) -> Pos {
        self.tokens[self.at].pos
    }

    fn is_sym(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::Sym(t) if *t == s)
    }

    fn expect(&mut self, s: &str) -> Result<()> {
        if self.is_sym(s) {
            self.at += 1;
            Ok(())
        } else {
            Err(Error::new(self.pos(), format!("expected `{s}` here")))
        }
    }

    fn ident(&mut self) -> Result<String> {
        match self.peek().clone() {
            Tok::Ident(name) => {
                self.at += 1;
                Ok(name)
            }
            _ => Err(Error::new(self.pos(), "expected a name here")),
        }
    }

    /// `name params = expr` (after the `let`)
    fn binding(&mut self) -> Result<(String, Rc<Expr>)> {
        let name = self.ident()?;
        let mut params = Vec::new();
        while let Tok::Ident(_) = self.peek() {
            params.push((self.ident()?, self.pos()));
        }
        self.expect("=")?;
        let mut value = self.expr()?;
        for (param, pos) in params.into_iter().rev() {
            value = shallow(mk(ExprKind::Lambda(param, value), pos))?;
        }
        Ok((name, value))
    }

    /// Whether the next token ends the expression: the end, a closing bracket, or a new
    /// top-level `let`
    fn at_end(&self) -> bool {
        match self.peek() {
            Tok::Eof | Tok::In => true,
            Tok::Let => self.pos().col == 1,
            Tok::Sym(s) => matches!(*s, ")" | "]" | "," | "="),
            _ => false,
        }
    }

    /// Into something nested (brackets, `-`, `<|`, `$` ...), if it's not too deep
    fn nest<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.nesting >= MAX_NESTING {
            return Err(Error::new(self.pos(), format!("this is nested more than {MAX_NESTING} deep")));
        }
        self.nesting += 1;
        let r = f(self);
        self.nesting -= 1;
        r
    }

    fn expr(&mut self) -> Result<Rc<Expr>> {
        self.nest(|p| p.expr_in())
    }

    fn expr_in(&mut self) -> Result<Rc<Expr>> {
        // `$`: loosest, right-associative
        let lhs = self.pipe()?;
        if self.is_sym("$") {
            let pos = self.pos();
            self.at += 1;
            let rhs = self.expr()?;
            return shallow(app(lhs, rhs, pos));
        }
        Ok(lhs)
    }

    fn pipe(&mut self) -> Result<Rc<Expr>> {
        let mut lhs = self.back_pipe()?;
        while self.is_sym("|>") {
            let pos = self.pos();
            self.at += 1;
            let f = self.back_pipe()?;
            lhs = shallow(app(f, lhs, pos))?;
        }
        Ok(lhs)
    }

    fn back_pipe(&mut self) -> Result<Rc<Expr>> {
        let lhs = self.sum()?;
        if self.is_sym("<|") {
            let pos = self.pos();
            self.at += 1;
            let rhs = self.nest(|p| p.back_pipe())?;
            return shallow(app(lhs, rhs, pos));
        }
        Ok(lhs)
    }

    fn sum(&mut self) -> Result<Rc<Expr>> {
        let mut lhs = self.product()?;
        loop {
            let name = if self.is_sym("+") {
                "+"
            } else if self.is_sym("-") {
                "-"
            } else {
                return Ok(lhs);
            };
            let pos = self.pos();
            self.at += 1;
            let rhs = self.product()?;
            lhs = shallow(op(name, lhs, rhs, pos))?;
        }
    }

    fn product(&mut self) -> Result<Rc<Expr>> {
        let mut lhs = self.unary()?;
        loop {
            let name = if self.is_sym("*") {
                "*"
            } else if self.is_sym("/") {
                "/"
            } else {
                return Ok(lhs);
            };
            let pos = self.pos();
            self.at += 1;
            let rhs = self.unary()?;
            lhs = shallow(op(name, lhs, rhs, pos))?;
        }
    }

    fn unary(&mut self) -> Result<Rc<Expr>> {
        if self.is_sym("-") {
            let pos = self.pos();
            self.at += 1;
            let x = self.nest(|p| p.unary())?;
            return shallow(app(mk(ExprKind::Var("negate".into()), pos), x, pos));
        }
        self.application()
    }

    fn starts_atom(&self) -> bool {
        if self.at_end() {
            return false;
        }
        match self.peek() {
            Tok::Num(_) | Tok::Ident(_) | Tok::Str(_) | Tok::Let => true,
            Tok::Sym(s) => matches!(*s, "(" | "[" | "\\"),
            _ => false,
        }
    }

    fn application(&mut self) -> Result<Rc<Expr>> {
        let mut f = self.atom()?;
        while self.starts_atom() {
            let pos = self.pos();
            // A lambda or let as the last argument takes the rest of the expression
            let x = self.atom()?;
            f = shallow(app(f, x, pos))?;
        }
        Ok(f)
    }

    fn atom(&mut self) -> Result<Rc<Expr>> {
        let pos = self.pos();
        match self.peek().clone() {
            Tok::Num(n) => {
                self.at += 1;
                Ok(mk(ExprKind::Num(n), pos))
            }
            Tok::Str(s) => {
                self.at += 1;
                Ok(mk(ExprKind::Str(s.into()), pos))
            }
            Tok::Ident(name) => {
                self.at += 1;
                Ok(mk(ExprKind::Var(name), pos))
            }
            Tok::Let => {
                self.at += 1;
                let (name, value) = self.binding()?;
                if self.peek() != &Tok::In {
                    return Err(Error::new(self.pos(), "expected `in` after a local `let`"));
                }
                self.at += 1;
                let body = self.expr()?;
                shallow(mk(ExprKind::Let(name, value, body), pos))
            }
            Tok::Sym("(") => {
                self.at += 1;
                // An operator in brackets is its function: `(+)`, `(*)`
                if let Tok::Sym(s) = self.peek().clone()
                    && matches!(s, "+" | "-" | "*" | "/")
                    && matches!(self.tokens[self.at + 1].tok, Tok::Sym(")"))
                {
                    self.at += 2;
                    return Ok(mk(ExprKind::Var(s.into()), pos));
                }
                let e = self.expr()?;
                self.expect(")")?;
                Ok(e)
            }
            Tok::Sym("[") => {
                self.at += 1;
                let mut items = Vec::new();
                while !self.is_sym("]") {
                    items.push(self.expr()?);
                    if !self.is_sym("]") {
                        self.expect(",")?;
                    }
                }
                self.at += 1;
                shallow(mk(ExprKind::List(items), pos))
            }
            Tok::Sym("\\") => {
                self.at += 1;
                let mut params = vec![(self.ident()?, pos)];
                while let Tok::Ident(_) = self.peek() {
                    params.push((self.ident()?, self.pos()));
                }
                self.expect("->")?;
                let mut body = self.expr()?;
                for (param, pos) in params.into_iter().rev() {
                    body = shallow(mk(ExprKind::Lambda(param, body), pos))?;
                }
                Ok(body)
            }
            Tok::Eof => Err(Error::new(pos, "the song ends in the middle of an expression")),
            _ => Err(Error::new(pos, "expected a value here")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(e: &Expr) -> String {
        match &e.kind {
            ExprKind::Num(n) => format!("{n}"),
            ExprKind::Str(s) => format!("{s:?}"),
            ExprKind::Var(v) => v.clone(),
            ExprKind::App(f, x) => format!("({} {})", show(f), show(x)),
            ExprKind::Lambda(p, b) => format!("(\\{p} -> {})", show(b)),
            ExprKind::Let(n, v, b) => format!("(let {n} = {} in {})", show(v), show(b)),
            ExprKind::List(items) => format!("[{}]", items.iter().map(|i| show(i)).collect::<Vec<_>>().join(", ")),
        }
    }

    #[test]
    fn precedence() {
        let b = parse("let x = a <| b |> c $ d + 2 * f 3 - -1\nlet y q = q", 0).unwrap();
        assert_eq!(show(&b[0].value), "((c (a b)) ((- ((+ d) ((* 2) (f 3)))) (negate 1)))");
        assert_eq!(show(&b[1].value), "(\\q -> q)");
    }

    #[test]
    fn layout_and_comments() {
        let src = "-- a song\nlet a =\n  saw 220 -- detuned\n    |> lowpass 800 0.2\nlet b = let c = 1 in c + 1\n";
        let b = parse(src, 0).unwrap();
        assert_eq!(b.len(), 2);
        assert_eq!(show(&b[0].value), "(((lowpass 800) 0.2) (saw 220))");
        assert_eq!(show(&b[1].value), "(let c = 1 in ((+ c) 1))");
    }

    #[test]
    fn errors_say_where() {
        let e = parse("let a = (saw 220\n", 0).unwrap_err();
        assert_eq!((e.pos.line, e.pos.col), (2, 1));
    }
}

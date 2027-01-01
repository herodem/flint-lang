//! `flint fmt`: one fixed look for source code (spaces, indentation, line breaks).
//!
//! It works on the tokens of the file, not on the parsed program, so nothing that is
//! written gets lost: comments and blank lines are read from the text between the tokens.
//! What is decided here is only the space between two tokens:
//!
//! - lines are indented by 4 spaces for every open bracket; a statement that goes on
//!   on the next line gets 4 more,
//! - `{` is at the end of the line (alone only below a `where` / `req` / `ens` line),
//! - a block is either whole on one line, or every statement has its own line,
//! - inside a statement the author's line breaks stay (long lines are not wrapped),
//! - at most one blank line in a row; comments behind code that stood in a column stay in one.
//!
//! At the end the result is read again: it must have the same tokens and the same
//! comments, otherwise the file is left as it is (`Failure::Changed`).

use crate::error::{Diag, Span};
use crate::lexer::{self, Token};

const INDENT: usize = 4;

pub enum Failure {
    /// The file has mistakes.
    Source(Vec<Diag>),
    /// The result would not be the same program (a mistake of the formatter).
    Changed,
}

pub fn format(src: &str) -> Result<String, Failure> {
    let tokens = lexer::lex(src).map_err(Failure::Source)?;
    let parts = parts(src, &tokens);
    let roles = Roles::new(src, tokens)?;
    let out = Writer::new(src, &parts, &roles).run();
    let eol = if src.find('\n').is_some_and(|i| src[..i].ends_with('\r')) { "\r\n" } else { "\n" };
    let out: String = out.iter().flat_map(|l| [l.as_str(), eol]).collect();
    if same(src, &parts, &roles.t, &out) { Ok(out) } else { Err(Failure::Changed) }
}

/// Whether `out` has the same tokens and comments, and `>>`, `<<=`... are still together.
fn same(src: &str, old: &[Part], old_tokens: &[(Token, Span)], out: &str) -> bool {
    let Ok(new_tokens) = lexer::lex(out) else { return false };
    let new = parts(out, &new_tokens);
    let bare = |s: &str| s.split_whitespace().collect::<String>();
    let glued = |t: &[(Token, Span)], i: usize| t.get(i + 1).is_some_and(|n| n.1.start == t[i].1.end);
    let angle = |t: &Token| matches!(t, Token::Lt | Token::Gt | Token::Le | Token::Ge);
    old.len() == new.len()
        && old_tokens.len() == new_tokens.len()
        && old.iter().zip(&new).all(|(a, b)| a.token.is_some() == b.token.is_some() && (a.token.is_some() || bare(&src[a.at.clone()]) == bare(&out[b.at.clone()])))
        && (0..old_tokens.len()).all(|i| {
            src[old_tokens[i].1.clone()] == out[new_tokens[i].1.clone()]
                && (!angle(&old_tokens[i].0) || !old_tokens.get(i + 1).is_some_and(|n| angle(&n.0)) || !glued(old_tokens, i) || glued(&new_tokens, i))
        })
}

/// A token or a comment.
struct Part {
    at: Span,
    /// The index of the token; `None` for a comment.
    token: Option<usize>,
    /// Line ends between the part before and this one.
    lines: usize,
}

fn parts(src: &str, tokens: &[(Token, Span)]) -> Vec<Part> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut at = 0;
    for i in 0..=tokens.len() {
        let end = tokens.get(i).map_or(src.len(), |t| t.1.start);
        let mut lines = 0;
        while at < end {
            let rest = &src[at..end];
            if rest.starts_with("//") || rest.starts_with("/*") {
                let len = if rest.starts_with("//") { rest.find('\n').unwrap_or(rest.len()) } else { rest.find("*/").map_or(rest.len(), |i| i + 2) };
                out.push(Part { at: at..at + rest[..len].trim_end().len(), token: None, lines });
                lines = 0;
                at += len;
            } else {
                lines += usize::from(rest.starts_with('\n'));
                at += rest.chars().next().map_or(1, char::len_utf8);
            }
        }
        if let Some(t) = tokens.get(i) {
            out.push(Part { at: t.1.clone(), token: Some(i), lines });
            at = t.1.end;
        }
    }
    out
}

/// What a token means where it stands, as far as the spaces around it need to know.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Role {
    Plain,
    /// An operator in front of its value: `-x`, `*p`, `&mut a`.
    Prefix,
    /// `<` and `>` around type arguments.
    Generic,
    /// The `)` of `(u8)x`.
    Cast,
    /// A `<` that compares, inside type arguments.
    Compare,
    /// The `]` of `#[...]`.
    Attribute,
    /// The `#` and `)` of `#(value)` in a `quote`.
    Hole,
    /// `req` / `ens` as words of a contract.
    Clause,
}

struct Roles {
    t: Vec<(Token, Span)>,
    role: Vec<Role>,
    /// The other bracket of a bracket.
    pair: Vec<usize>,
    /// Whether the token follows the one before it without a space.
    glued: Vec<bool>,
}

impl Roles {
    fn new(src: &str, t: Vec<(Token, Span)>) -> Result<Roles, Failure> {
        let pair = brackets(&t).map_err(|d| Failure::Source(vec![d]))?;
        let glued = (0..t.len()).map(|i| i > 0 && t[i - 1].1.end == t[i].1.start).collect();
        let n = t.len();
        let mut r = Roles { t, role: vec![Role::Plain; n], pair, glued };
        for i in 0..n {
            if r.role[i] == Role::Plain && *r.at(i) == Token::Lt {
                r.type_arguments(i);
            }
        }
        for i in 0..n {
            if r.role[i] == Role::Plain {
                r.role[i] = r.find(src, i);
            }
        }
        Ok(r)
    }

    fn at(&self, i: usize) -> &Token {
        self.t.get(i).map_or(&Token::Semi, |t| &t.0)
    }

    fn before(&self, i: usize) -> &Token {
        if i == 0 { &Token::Semi } else { self.at(i - 1) }
    }

    /// `x.copy()`, `fn copy()`: a keyword that is a name here.
    fn is_name(&self, i: usize) -> bool {
        match self.at(i) {
            Token::Ident(_) => true,
            Token::Copy if *self.at(i + 1) == Token::LParen => true,
            Token::Copy | Token::Match | Token::Type | Token::In | Token::Ref => matches!(self.before(i), Token::Dot | Token::ColonColon | Token::Fn),
            _ => false,
        }
    }

    /// Whether a value (or a type) ends with this token, so that `-` after it is a minus.
    fn ends_value(&self, i: usize) -> bool {
        match self.at(i) {
            Token::Ident(_) => self.role[i] != Role::Clause,
            Token::Int(_) | Token::Float(_) | Token::Str(_) | Token::Char(_) | Token::Byte(_) => true,
            Token::This | Token::True | Token::False | Token::Undefined | Token::Dollar => true,
            Token::RParen => self.role[i] != Role::Cast,
            Token::RBracket => self.role[i] != Role::Attribute,
            Token::Gt => self.role[i] == Role::Generic,
            Token::PlusPlus | Token::MinusMinus => i > 0 && self.role[i] != Role::Prefix,
            _ => self.is_name(i),
        }
    }

    /// Marks the `<` at `i` and its `>` when they stand around types: `List<i32>`, not `a < b`.
    fn type_arguments(&mut self, i: usize) {
        let head = i.wrapping_sub(1);
        let hole = |r: &Roles, i: usize| *r.at(i) == Token::RParen && r.pair[i] > 0 && *r.at(r.pair[i] - 1) == Token::Hash;
        let declared = matches!(self.before(head), Token::Fn | Token::Struct | Token::Enum | Token::Trait | Token::Impl | Token::Type);
        let type_like = match self.before(i) {
            Token::Impl => true,
            Token::Ident(n) => declared || n == "string" || n.trim_start_matches('_').starts_with(char::is_uppercase),
            Token::RParen if i > 0 => hole(self, head),
            Token::Copy => declared,
            // (`quote { <'de> }`)
            Token::LBrace => true,
            _ => return,
        };
        // `count<MAX < 5 ? 1 : 2>`: the inner `<` with spaces around it compares.
        let compares = |r: &Roles, k: usize| r.glued[i] && k + 1 < r.t.len() && !r.glued[k] && !r.glued[k + 1];
        let mut compared = Vec::new();
        let mut open = vec![i];
        let mut marks = vec![i];
        let mut k = i + 1;
        while let Some(&start) = open.last() {
            match self.at(k) {
                Token::Lt if compares(self, k) => compared.push(k),
                Token::Lt if matches!(self.before(k), Token::Ident(_) | Token::RParen) && k > start + 1 => {
                    open.push(k);
                    marks.push(k);
                }
                Token::Gt => {
                    open.pop();
                    marks.push(k);
                }
                // (`List<u8, { MAX > 10 ? 64 : 16 }>`)
                Token::LParen | Token::LBracket | Token::LBrace => k = self.pair[k],
                Token::Ident(_) | Token::ColonColon | Token::Comma | Token::Lifetime(_) | Token::Amp | Token::Mut | Token::Const | Token::Star => {}
                Token::Int(_) | Token::Char(_) | Token::True | Token::False | Token::Own | Token::Fn | Token::Colon | Token::Plus | Token::Minus => {}
                Token::Eq | Token::Ellipsis | Token::Hash => {}
                // `List<u8, MAX / 2>`
                Token::Slash | Token::Percent | Token::Pipe | Token::Caret | Token::Question | Token::Dot | Token::Bang | Token::EqEq | Token::NotEq | Token::Ge | Token::Le => {}
                _ => return,
            }
            k += 1;
        }
        let spaced = !self.glued[i] && !self.glued[i + 1] && !self.glued[k - 1];
        let fits = match self.at(k) {
            Token::LParen => true,
            _ if !type_like => false,
            Token::Int(_) | Token::Float(_) | Token::Str(_) | Token::Char(_) | Token::Byte(_) | Token::Minus | Token::This | Token::Bang => false,
            _ => true,
        };
        if fits && (declared || matches!(self.before(i), Token::Impl | Token::LBrace) || !spaced) {
            for m in marks {
                self.role[m] = Role::Generic;
            }
            for c in compared {
                self.role[c] = Role::Compare;
            }
        }
    }

    fn find(&self, src: &str, i: usize) -> Role {
        let value_before = i > 0 && self.ends_value(i - 1);
        match self.at(i) {
            Token::Star | Token::Amp if matches!(self.at(i + 1), Token::Mut | Token::Const | Token::Lifetime(_)) => Role::Prefix,
            Token::Star | Token::Amp | Token::AndAnd | Token::Minus | Token::PlusPlus | Token::MinusMinus if !value_before => Role::Prefix,
            Token::Bang | Token::Tilde => Role::Prefix,
            Token::Hash if *self.at(i + 1) == Token::LParen => Role::Hole,
            Token::RBracket => {
                let open = self.pair[i];
                let bang = open > 1 && *self.at(open - 1) == Token::Bang && *self.at(open - 2) == Token::Hash;
                if bang || (open > 0 && *self.at(open - 1) == Token::Hash) { Role::Attribute } else { Role::Plain }
            }
            Token::RParen if self.pair[i] > 0 && self.role[self.pair[i] - 1] == Role::Hole => Role::Hole,
            Token::RParen if self.is_cast(src, i) => Role::Cast,
            Token::Ident(n) if (n == "req" || n == "ens") && i > 0 => {
                // (a clause stands behind the `)` of the parameters, a type or another condition)
                let follows = value_before || matches!(self.before(i), Token::RBrace);
                if follows && !matches!(self.at(i + 1), Token::Eq | Token::ColonEq | Token::Semi | Token::Comma | Token::RParen | Token::Dot) { Role::Clause } else { Role::Plain }
            }
            _ => Role::Plain,
        }
    }

    /// Whether the `)` at `close` ends a cast: `(u8)x`, `(*const u8)p`, `(Status)-1`.
    fn is_cast(&self, src: &str, close: usize) -> bool {
        let open = self.pair[close];
        let word = matches!(self.before(open), Token::If | Token::While | Token::For | Token::Foreach | Token::Match | Token::Fn | Token::Const | Token::Asm | Token::IncludeStr | Token::IncludeBytes | Token::Hash);
        if word || close == open + 1 || (open > 0 && self.ends_value(open - 1)) {
            return false;
        }
        let mut k = open + 1;
        while k < close {
            match self.at(k) {
                Token::Ident(_) | Token::ColonColon | Token::Const | Token::Mut | Token::Lifetime(_) => {}
                Token::Star | Token::Amp if self.role[k] == Role::Prefix => {}
                Token::Lt if self.role[k] == Role::Generic => {
                    let mut depth = 1;
                    while depth > 0 {
                        k += 1;
                        match self.at(k) {
                            Token::Lt => depth += 1,
                            Token::Gt => depth -= 1,
                            _ => {}
                        }
                    }
                }
                Token::LBracket if k > open + 1 => k = self.pair[k],
                Token::LParen if k == open + 1 => k = self.pair[k],
                _ => return false,
            }
            k += 1;
        }
        match self.at(close + 1) {
            Token::Ident(_) | Token::Int(_) | Token::Float(_) | Token::Str(_) | Token::Char(_) | Token::Byte(_) => true,
            Token::This | Token::True | Token::False | Token::Dollar | Token::LParen | Token::Bang | Token::Tilde => true,
            // `(i32)-x` but `(a) - x`
            Token::Minus | Token::Star | Token::Amp => {
                let name = &src[self.t[open + 1].1.start..self.t[close - 1].1.end];
                let number = matches!(name, "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "f32" | "f64");
                let own_type = name.starts_with(char::is_uppercase) && name.contains(char::is_lowercase);
                number || own_type || name.starts_with('*')
            }
            _ => false,
        }
    }

    /// Whether `t` is the `!` or `[` of `#![...]`.
    fn in_attribute(&self, t: usize) -> bool {
        t > 0 && (*self.at(t - 1) == Token::Hash || (*self.at(t - 1) == Token::Bang && t > 1 && *self.at(t - 2) == Token::Hash))
    }

    /// Whether there is a space between token `i` and the one before it, on one line.
    fn space(&self, src: &str, i: usize) -> bool {
        use Token::*;
        let (p, c) = (self.at(i - 1), self.at(i));
        let (pr, cr) = (self.role[i - 1], self.role[i]);
        // (`#(value)` in a `quote`: its spaces decide what the made code looks like)
        if cr == Role::Hole && *c == Hash || pr == Role::Hole && *p == RParen {
            return !self.glued[i];
        }
        let list = |open: usize| open > 0 && *self.at(open - 1) == ColonColon;
        let wanted = match (p, c) {
            (LBrace, RBrace) => true,
            (LBrace, _) => !list(i - 1),
            (_, RBrace) => !list(self.pair[i]),
            (LParen | LBracket | Dot | ColonColon | DotDot | DotDotLt | Hash, _) => false,
            (_, Comma | RParen | RBracket | Dot) => false,
            (Semi, Semi) => i > 1 && *self.at(i - 2) != LParen,
            (_, Semi) => false,
            _ if pr == Role::Prefix || pr == Role::Cast => false,
            (Lt, _) if pr == Role::Generic => false,
            (_, Lt | Gt) if cr == Role::Generic => false,
            // `<<`, `>>`, `<<=`, `>>=`
            (Lt, Lt | Le) | (Gt, Gt | Ge) => !self.glued[i],
            (_, ColonColon) => !(self.ends_value(i - 1) || matches!(p, Str(_))),
            (_, DotDot | DotDotLt) => !self.ends_value(i - 1),
            (_, Ellipsis) => !self.ends_value(i - 1),
            (_, PlusPlus | MinusMinus) if cr != Role::Prefix => false,
            (Fn | Asm | IncludeStr | IncludeBytes, LParen) => false,
            // `#[unsafe(export)]`
            (Unsafe, LParen) => false,
            (_, LParen | LBracket) => !self.ends_value(i - 1),
            _ => true,
        };
        // Together the two would be read as something else: `- -x`, `& &x`.
        wanted || (!self.glued[i] && !self.may_touch(src, i))
    }

    fn may_touch(&self, src: &str, i: usize) -> bool {
        // (`t.0 .1`: `0.1` is a number)
        if *self.at(i) == Token::Dot && matches!((self.before(i), self.at(i + 1)), (Token::Int(_), Token::Int(_))) {
            return false;
        }
        let (a, b) = (&src[self.t[i - 1].1.clone()], &src[self.t[i].1.clone()]);
        lexer::lex(&format!("{a}{b}")).is_ok_and(|t| t.len() == 2 && t[0].1.end == a.len())
    }
}

/// For every bracket the index of the other one.
fn brackets(t: &[(Token, Span)]) -> Result<Vec<usize>, Diag> {
    let mut pair = vec![0; t.len()];
    let mut open: Vec<usize> = Vec::new();
    for (i, (tok, at)) in t.iter().enumerate() {
        let wanted = match tok {
            Token::LParen | Token::LBrace | Token::LBracket => {
                open.push(i);
                continue;
            }
            Token::RParen => Token::LParen,
            Token::RBrace => Token::LBrace,
            Token::RBracket => Token::LBracket,
            _ => continue,
        };
        match open.pop() {
            Some(o) if t[o].0 == wanted => (pair[o], pair[i]) = (i, o),
            o => {
                let mut d = Diag::new(at.clone(), format!("{tok} has no {wanted} that belongs to it"));
                d.label("not expected here");
                if let Some(o) = o {
                    d.note(t[o].1.clone(), format!("this {} is still open", t[o].0));
                }
                return Err(d);
            }
        }
    }
    match open.pop() {
        Some(o) => {
            let mut d = Diag::new(t[o].1.clone(), format!("this {} is never closed", t[o].0));
            d.label("opened here");
            Err(d)
        }
        None => Ok(pair),
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    /// Statements or declarations.
    Block,
    /// The arms of a `match`.
    Arms,
    /// `Point { x = 1 }`, the variants of an `enum`, `use a::{b, c}`.
    List,
    /// `( )` and `[ ]`.
    Group,
}

/// An open bracket (or the file).
struct Frame {
    kind: Kind,
    /// The variants of an `enum`: nothing follows them but `= Default;`.
    is_enum: bool,
    /// The body of `do { } while (..);`.
    is_do: bool,
    /// The indentation of the line that opens it.
    base: usize,
    /// The indentation of what is in it (one step more; in the file none).
    inside: usize,
    /// More lines: `{` ends a line and `}` starts one.
    broken: bool,
    /// Angle brackets open now.
    angles: usize,
    /// Where the statement (or item) starts: the line's indentation.
    statement: usize,
    /// The next token starts a statement or an item.
    fresh: bool,
    /// The statement declares something with a body (`fn`, `struct`, `impl`...), so `{` opens it.
    header: bool,
    /// A `where`, `req` or `ens` of this statement starts a line.
    clause_line: bool,
}

impl Frame {
    fn new(kind: Kind, base: usize, broken: bool) -> Frame {
        Frame { kind, is_enum: false, is_do: false, base, inside: base + INDENT, broken, angles: 0, statement: base, fresh: true, header: false, clause_line: false }
    }

    /// The indentation of a line that goes on with a statement.
    fn further(&self) -> usize {
        if self.kind == Kind::Group && !self.broken { self.inside } else { self.inside + INDENT }
    }

    fn restart(&mut self) {
        (self.fresh, self.header, self.clause_line) = (true, false, false);
    }
}

/// A comment behind code.
struct Trailing {
    text: String,
    /// Its column in the source, and the spaces in front of it.
    column: usize,
    gap: usize,
    /// How far the line has moved to the right.
    moved: isize,
}

#[derive(Default)]
struct Line {
    indent: usize,
    /// The indentation that the lines inside a bracket opened here count from.
    base: usize,
    text: String,
    trailing: Option<Trailing>,
}

struct Writer<'a> {
    src: &'a str,
    parts: &'a [Part],
    r: &'a Roles,
    lines: Vec<Line>,
    /// The line each token is on.
    line_of: Vec<usize>,
    frames: Vec<Frame>,
    /// The bracket closed last: its kind, whether it was an `enum`, a `do`, on more lines.
    closed: (Kind, bool, bool, bool),
}

impl<'a> Writer<'a> {
    fn new(src: &'a str, parts: &'a [Part], r: &'a Roles) -> Self {
        // (the file is like a block without its brackets: `inside()` is column 0)
        let file = Frame { inside: 0, ..Frame::new(Kind::Block, 0, true) };
        Writer { src, parts, r, lines: Vec::new(), line_of: vec![0; r.t.len()], frames: vec![file], closed: (Kind::Group, false, false, false) }
    }

    fn run(mut self) -> Vec<String> {
        for i in 0..self.parts.len() {
            match self.parts[i].token {
                Some(t) => self.token(i, t),
                None => self.comment(i),
            }
        }
        align(&mut self.lines);
        let mut out: Vec<String> = Vec::with_capacity(self.lines.len());
        for l in &self.lines {
            let mut s = if l.text.is_empty() { String::new() } else { " ".repeat(l.indent) };
            s.push_str(&l.text);
            if let Some(t) = &l.trailing {
                s.extend(std::iter::repeat_n(' ', t.gap));
                s.push_str(&t.text);
            }
            out.push(s);
        }
        out
    }

    fn frame(&mut self) -> &mut Frame {
        self.frames.last_mut().expect("the frame of the file")
    }

    fn new_line(&mut self, indent: usize, blank: bool) {
        if blank && !self.lines.is_empty() {
            self.lines.push(Line::default());
        }
        self.lines.push(Line { indent, base: indent, ..Line::default() });
    }

    /// Whether token `t` ends or goes on with what the block closed before it began.
    fn goes_on(&self, t: usize) -> bool {
        use Token::*;
        let (kind, is_enum, is_do, _) = self.closed;
        match self.r.at(t) {
            _ if kind == Kind::Group => true,
            Eq | Semi | Comma => true,
            _ if is_enum => false,
            _ if kind == Kind::List => true,
            While => is_do,
            Else | RParen | RBracket | RBrace | Dot | Question | Colon | Plus | Slash | Percent | OrOr | EqEq | NotEq | Lt | Gt | Le | Ge | Pipe | Caret | As => true,
            AndAnd => self.r.role[t] != Role::Prefix,
            _ => false,
        }
    }

    fn token(&mut self, i: usize, t: usize) {
        let r = self.r;
        let tok = r.at(t);
        let source_break = self.parts[i].lines > 0;
        let blank = self.parts[i].lines > 1;
        let after_comment = i > 0 && self.parts[i - 1].token.is_none();
        let after_line_comment = after_comment && self.src[self.parts[i - 1].at.clone()].starts_with("//");
        let prev = if t == 0 { &Token::Semi } else { r.at(t - 1) };
        let closes = matches!(tok, Token::RParen | Token::RBrace | Token::RBracket);

        // The end of a statement behind a `}`.
        if *prev == Token::RBrace && t > 0 && !self.goes_on(t) && matches!(self.frame().kind, Kind::Block | Kind::Arms) {
            self.frame().restart();
        }
        let closed = self.closed;
        // (`#(fields)` on its own line in a `quote` stands for whole statements)
        if source_break && t > 0 && *prev == Token::RParen && r.role[t - 1] == Role::Hole && self.frame().kind == Kind::Block && !matches!(tok, Token::LBrace | Token::Dot | Token::Eq | Token::ColonEq | Token::Question | Token::Colon | Token::Plus | Token::AndAnd | Token::OrOr) {
            self.frame().restart();
        }
        let f = self.frame();
        let first = matches!(prev, Token::LParen | Token::LBrace | Token::LBracket) && t > 0;
        let starts = f.fresh && !closes;
        let clause = matches!(tok, Token::Where) || r.role[t] == Role::Clause;
        let block = *tok == Token::LBrace && !f.fresh;

        let breaks = if t == 0 && i == 0 {
            true
        } else if after_line_comment {
            true
        } else if *tok == Token::RBrace || (first && *prev == Token::LBrace) {
            if after_comment { source_break || *tok == Token::RBrace && f.broken } else { f.broken }
        } else if block && f.clause_line && f.header {
            true
        } else if !after_comment && (block || matches!(tok, Token::Comma | Token::Semi)) {
            false
        } else if !after_comment && *tok == Token::Else && *prev == Token::RBrace {
            source_break && !closed.3
        } else if !after_comment && *tok == Token::While && *prev == Token::RBrace && closed.2 {
            false
        } else if !after_comment && starts && f.broken && !first && matches!(f.kind, Kind::Block | Kind::Arms) && r.role[t - 1] != Role::Attribute && !r.in_attribute(t) {
            true
        } else {
            source_break
        };

        let f = self.frame();
        if first && f.kind == Kind::Group {
            f.broken = breaks;
        }
        if breaks {
            let indent = if closes {
                f.base
            } else if starts || block && f.header || *tok == Token::Else {
                f.inside
            } else {
                f.further()
            };
            let keep = blank && (starts || after_comment) && !closes && !(first && !after_comment);
            self.new_line(indent, keep);
            if clause {
                self.frame().clause_line = true;
            }
        } else if i > 0 && (after_comment || r.space(self.src, t)) {
            let bracket = after_comment && r.glued[t];
            if !bracket {
                self.lines.last_mut().expect("a line").text.push(' ');
            }
        }
        let here = self.lines.len() - 1;
        self.line_of[t] = here;
        let line = &mut self.lines[here];
        line.text.push_str(&self.src[r.t[t].1.clone()]);
        let indent = line.base;
        if starts {
            self.frame().statement = indent;
        }

        // What the token changes.
        match tok {
            Token::LParen | Token::LBrace | Token::LBracket => self.open(t, indent),
            Token::RParen | Token::RBrace | Token::RBracket => {
                if let Some(f) = self.frames.pop() {
                    let lines = self.line_of[r.pair[t]] != here;
                    self.closed = (f.kind, f.is_enum, f.is_do, lines);
                }
                // (`#[test]` on its own line: the function still has to start)
                if r.role[t] != Role::Attribute {
                    self.frame().fresh = false;
                }
                return;
            }
            _ => {}
        }
        if matches!(tok, Token::LParen | Token::LBrace | Token::LBracket) {
            return;
        }
        let f = self.frame();
        match tok {
            Token::Lt if r.role[t] == Role::Generic => f.angles += 1,
            Token::Gt if r.role[t] == Role::Generic => f.angles -= 1,
            Token::Semi => return f.restart(),
            Token::Comma if f.angles == 0 && f.kind != Kind::Block => return f.restart(),
            Token::Struct | Token::Enum | Token::Impl | Token::Trait | Token::Where => f.header = true,
            Token::Fn if matches!(r.at(t + 1), Token::Ident(_) | Token::Copy) => f.header = true,
            Token::Ident(n) if n == "union" && matches!(r.at(t + 1), Token::Ident(_)) => f.header = true,
            Token::FatArrow | Token::ColonEq => f.header = false,
            _ => {}
        }
        // (the `#` and `!` of an attribute do not start what the attribute belongs to)
        if !(matches!(tok, Token::Hash | Token::Bang) && matches!(r.at(t + 1), Token::Bang | Token::LBracket)) {
            f.fresh = false;
        }
    }

    fn open(&mut self, t: usize, indent: usize) {
        let r = self.r;
        let close = r.pair[t];
        let f = self.frame();
        let (header, statement) = (f.header, f.statement);
        let mut new = Frame::new(Kind::Group, indent, false);
        if *r.at(t) == Token::LBrace {
            let start = r.t[t].1.end;
            let whole = &self.src[start..r.t[close].1.start];
            let prev = r.before(t);
            let is_enum = header && t > 1 && {
                let from = (0..t).rev().take_while(|&k| !matches!(r.at(k), Token::Semi | Token::LBrace | Token::RBrace)).last().unwrap_or(t);
                (from..t).any(|k| *r.at(k) == Token::Enum)
            };
            let arms = *prev == Token::RParen && r.pair[t - 1] > 0 && *r.at(r.pair[t - 1] - 1) == Token::Match;
            let quote = matches!(prev, Token::Ident(n) if n == "quote");
            let named = matches!(prev, Token::Ident(_) | Token::Gt | Token::ColonColon);
            new.kind = match () {
                _ if arms => Kind::Arms,
                _ if is_enum || (named && !header && !quote) => Kind::List,
                _ => Kind::Block,
            };
            new.is_enum = is_enum;
            new.is_do = *prev == Token::Do;
            let empty = whole.trim().is_empty();
            new.broken = !empty && if new.kind == Kind::List { self.breaks_directly(t, close) } else { whole.contains('\n') };
            if header {
                new.base = statement;
                new.inside = statement + INDENT;
            } else if *prev == Token::RParen {
                // `if (a` + `&& b) {`: the body counts from the line of the `if`.
                new.base = self.lines[self.line_of[r.pair[t - 1]]].base;
                new.inside = new.base + INDENT;
            }
        }
        let f = self.frame();
        f.fresh = f.fresh && t > 0 && matches!(r.before(t), Token::Hash | Token::Bang) && *r.at(t) == Token::LBracket;
        self.frames.push(new);
    }

    /// Whether a line ends between the items of the brackets (not only inside an item).
    fn breaks_directly(&self, open: usize, close: usize) -> bool {
        let mut from = self.r.t[open].1.end;
        let mut k = open + 1;
        loop {
            if self.src[from..self.r.t[k].1.start].contains('\n') {
                return true;
            }
            if k == close {
                return false;
            }
            if matches!(self.r.at(k), Token::LParen | Token::LBrace | Token::LBracket) {
                k = self.r.pair[k];
            }
            from = self.r.t[k].1.end;
            k += 1;
        }
    }

    fn comment(&mut self, i: usize) {
        let part = &self.parts[i];
        let text = &self.src[part.at.clone()];
        let line_start = self.src[..part.at.start].rfind('\n').map_or(0, |i| i + 1);
        let before = &self.src[line_start..part.at.start];
        let column = width(before);
        let next = self.parts[i + 1..].iter().find_map(|p| p.token);
        let prev = self.parts[..i].iter().rev().find_map(|p| p.token);
        let own_line = i == 0 || part.lines > 0;
        if own_line {
            // Behind the end of a statement or in front of the next one?
            if let (Some(p), Some(n)) = (prev, next) {
                if *self.r.at(p) == Token::RBrace && !self.goes_on(n) && matches!(self.frame().kind, Kind::Block | Kind::Arms) {
                    self.frame().restart();
                }
            }
            let after_open = i > 0 && self.parts[i - 1].token.is_some_and(|p| matches!(self.r.at(p), Token::LParen | Token::LBrace | Token::LBracket));
            let closing = next.is_none_or(|n| matches!(self.r.at(n), Token::RParen | Token::RBrace | Token::RBracket | Token::Else));
            let f = self.frame();
            if after_open {
                f.broken = true;
            }
            let indent = if f.fresh || closing { f.inside } else { f.further() };
            self.new_line(indent, part.lines > 1 && !after_open);
        } else {
            let first_in_line = text.starts_with("//") || self.parts.get(i + 1).is_none_or(|n| n.lines > 0);
            let line = self.lines.last_mut().expect("a line");
            if first_in_line && !text.contains('\n') && line.trailing.is_none() {
                let old_indent = width(&before[..before.len() - before.trim_start().len()]);
                let gap = column - width(before.trim_end());
                line.trailing = Some(Trailing { text: text.to_string(), column, gap, moved: line.indent as isize - old_indent as isize });
                return;
            }
            let glue = self.parts[i - 1].token.is_some_and(|p| matches!(self.r.at(p), Token::LParen | Token::LBracket));
            if !glue {
                line.text.push(' ');
            }
        }
        // The other lines of `/* */` move with the first one.
        let moved = if own_line { self.lines.last().expect("a line").indent as isize - column as isize } else { 0 };
        for (k, l) in text.lines().enumerate() {
            let l = l.trim_end();
            if k > 0 {
                let bare = l.trim_start();
                let indent = width(&l[..l.len() - bare.len()]).saturating_add_signed(moved);
                let base = self.lines.last().expect("a line").base;
                self.lines.push(Line { indent, base, text: bare.to_string(), trailing: None });
            } else {
                self.lines.last_mut().expect("a line").text.push_str(l);
            }
        }
    }
}

/// The columns a text takes; a tab goes to the next multiple of 4.
fn width(s: &str) -> usize {
    s.chars().fold(0, |n, c| if c == '\t' { n / INDENT * INDENT + INDENT } else { n + 1 })
}

/// Comments behind code: those that stood below each other in one column (up to a blank
/// line) do so again; the others keep their distance from the code.
fn align(lines: &mut [Line]) {
    let end = |l: &Line| l.indent + l.text.chars().count();
    let mut from = 0;
    while from < lines.len() {
        let Some(t) = &lines[from].trailing else {
            from += 1;
            continue;
        };
        let (column, moved) = (t.column, t.moved);
        let mut group = vec![from];
        let mut next = from + 1;
        while next < lines.len() && !(lines[next].text.is_empty() && lines[next].trailing.is_none()) {
            if let Some(t) = &lines[next].trailing {
                if t.column != column {
                    break;
                }
                group.push(next);
            }
            next += 1;
        }
        let wide = group.iter().any(|&k| lines[k].trailing.as_ref().is_some_and(|t| t.gap > 1));
        let furthest = group.iter().map(|&k| end(&lines[k]) + 1).max().unwrap_or(0);
        let target = column.saturating_add_signed(moved).max(furthest);
        for &k in &group {
            let e = end(&lines[k]);
            if let Some(t) = &mut lines[k].trailing {
                t.gap = if !wide { 1 } else if group.len() > 1 { target - e } else { t.gap.max(1) };
            }
        }
        from = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                if e.file_name() != "build" {
                    files(&p, out);
                }
            } else if p.extension().is_some_and(|x| x == "fl") {
                out.push(p);
            }
        }
    }

    fn look(src: &str, what: &str) -> String {
        match format(src) {
            Ok(s) => s,
            Err(Failure::Source(d)) => panic!("{what}: {}", d[0].msg),
            Err(Failure::Changed) => panic!("{what}: not the same program"),
        }
    }

    /// The text with other spaces and line ends between the tokens; the ones that must stay
    /// together or apart do.
    fn shake(src: &str, lines: bool, mut seed: u64) -> String {
        let tokens = lexer::lex(src).ok().unwrap();
        let parts = parts(src, &tokens);
        let r = Roles::new(src, tokens).ok().unwrap();
        let mut out = String::new();
        let mut old = 0;
        for (i, p) in parts.iter().enumerate() {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let dice = seed >> 60;
            let gap = &src[old..p.at.start];
            let code = p.token.is_some() && i > 0 && parts[i - 1].token.is_some();
            let t = p.token.unwrap_or(0);
            // (a `<` between values is told from one of types by its spaces, too)
            let fixed = !code || r.role[t - 1] == Role::Hole || r.role[t] == Role::Hole || [t - 1, t].iter().any(|&k| matches!(r.at(k), Token::Lt | Token::Gt | Token::Le | Token::Ge));
            if fixed || (gap.contains('\n') && !lines) {
                out.push_str(gap);
            } else if lines && dice == 0 {
                out.push('\n');
            } else if dice < 8 && r.may_touch(src, t) {
            } else {
                out.push_str(if dice % 2 == 0 { "  " } else { "\t" });
            }
            out.push_str(&src[p.at.clone()]);
            old = p.at.end;
        }
        out + &src[old..]
    }

    /// Every file of the project: the look depends only on the code and its line breaks,
    /// and formatting twice changes nothing.
    #[test]
    fn whole_project() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut all = Vec::new();
        files(&root.join("std"), &mut all);
        files(&root.join("examples"), &mut all);
        assert!(all.len() > 50);
        // (comments behind code stand where the author put them, so only the code counts)
        let code = |s: &str| s.lines().map(|l| l.split(" //").next().unwrap_or(l).trim_end().to_string()).collect::<Vec<_>>();
        for f in all {
            let name = f.display().to_string();
            let src = std::fs::read_to_string(&f).unwrap();
            let once = look(&src, &name);
            assert!(look(&once, &name) == once, "{name}: the second time differs");
            assert!(shake(&once, false, 7) != once);
            for (a, b) in code(&look(&shake(&once, false, 7), &name)).iter().zip(&code(&once)) {
                assert_eq!(a, b, "{name}: other spaces give another look");
            }
            for seed in 0..3 {
                let shaken = look(&shake(&src, true, seed), &name);
                let again = look(&shaken, &name);
                for (n, (a, b)) in again.lines().zip(shaken.lines()).enumerate() {
                    assert_eq!(a, b, "{name}, seed {seed}, line {}: the second time differs", n + 1);
                }
            }
        }
    }
}

//! `#[cfg(windows)]` before a part of a program: the part stays only when the condition
//! holds, otherwise the program is read as if it was not there (Rust's `#[cfg(...)]`).
//!
//! It is done on the tokens of a file, before anything else looks at them, so a `use` that
//! is left out loads no file, and a struct that is left out has no generators. As in Rust,
//! what is left out must still be written correctly: the parser reads it too, for its
//! mistakes only (`Twin`).

use crate::ast::Span;
use crate::cfg::{self, Setting};
use crate::error::Diag;
use crate::lexer::Token;
use crate::parser::{parse_module, ExtraNames};
use crate::repair::{brace, Brace};
use crate::tables::HashSet;

type Tokens = Vec<(Token, Span)>;

/// A part of a file with a condition.
#[derive(Clone)]
pub struct Region {
    pub span: Span,
    /// All conditions it stands under, also those around it (`cfg ( ... )`).
    pub conditions: Vec<Tokens>,
    pub active: bool,
}

/// The tokens of a file with what was left out, for the mistakes in it.
#[derive(Clone)]
pub struct Twin {
    tokens: Tokens,
    left_out: Vec<Span>,
}

#[derive(Default)]
pub struct Result {
    pub tokens: Tokens,
    pub regions: Vec<Region>,
    pub twin: Option<Twin>,
}

const PLACES: &str = "it can stand before a declaration, a statement, a field, a variant, a `match` arm, a parameter, an argument and an element of an array or a tuple";

fn opens(t: &Token) -> bool {
    matches!(t, Token::LParen | Token::LBracket | Token::LBrace)
}

fn closes(t: &Token) -> bool {
    matches!(t, Token::RParen | Token::RBracket | Token::RBrace)
}

/// For every bracket the place of its other half.
fn pairs(t: &[(Token, Span)]) -> Vec<Option<usize>> {
    let mut out = vec![None; t.len()];
    let mut stack: Vec<usize> = Vec::new();
    for (i, (tok, _)) in t.iter().enumerate() {
        if opens(tok) {
            stack.push(i);
        } else if closes(tok) {
            let fits = |o: &Token| matches!((o, tok), (Token::LParen, Token::RParen) | (Token::LBracket, Token::RBracket) | (Token::LBrace, Token::RBrace));
            if let Some(k) = stack.iter().rposition(|&o| fits(&t[o].0)) {
                out[stack[k]] = Some(i);
                out[i] = Some(stack[k]);
                stack.truncate(k);
            }
        }
    }
    out
}

/// What the parts between two brackets are.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// Declarations, members and statements.
    Block,
    /// Fields of a struct: each ends with `;`.
    Fields,
    /// Parts with commas between them.
    List,
    Arms,
    /// `<T, U>` of a declaration.
    TypeParams,
    None,
}

struct Reader<'a> {
    t: &'a [(Token, Span)],
    pair: Vec<Option<usize>>,
}

impl Reader<'_> {
    fn at(&self, i: usize) -> Option<&Token> {
        self.t.get(i).map(|x| &x.0)
    }

    /// The token after what starts at `i` (a whole pair of brackets counts as one).
    fn next(&self, i: usize) -> Option<usize> {
        if opens(self.at(i)?) {
            return self.pair[i].map(|c| c + 1);
        }
        (!closes(&self.t[i].0)).then_some(i + 1)
    }

    /// The attribute `#[...]` at `i`: the index of its `]`.
    fn attribute(&self, i: usize) -> Option<usize> {
        (self.at(i) == Some(&Token::Hash) && self.at(i + 1) == Some(&Token::LBracket)).then(|| self.pair[i + 1])?
    }

    fn is_cfg(&self, i: usize) -> bool {
        matches!(self.at(i + 2), Some(Token::Ident(n)) if n == "cfg")
    }

    /// The first token after the last `;`, `{` or `}` (or the bracket around) before `i`.
    fn head(&self, i: usize) -> usize {
        let mut k = i;
        while k > 0 {
            k = match &self.t[k - 1].0 {
                Token::Semi | Token::RBrace => return k,
                x if opens(x) => return k,
                x if closes(x) => match self.pair[k - 1] {
                    Some(o) => o,
                    None => return k,
                },
                _ => k - 1,
            };
        }
        0
    }

    /// What stands directly inside the bracket `open` (`None`: the file).
    fn inside(&self, open: Option<usize>, around: Option<usize>) -> Place {
        let Some(o) = open else { return Place::Block };
        let before = o.checked_sub(1).map(|p| &self.t[p].0);
        match self.t[o].0 {
            Token::LParen => match before {
                Some(Token::If | Token::While | Token::For | Token::Foreach | Token::Match | Token::Using | Token::Const) => Place::None,
                Some(Token::Ident(_) | Token::Gt | Token::RParen | Token::RBracket | Token::Copy | Token::Fn) => Place::List,
                // `(a, b)` is a tuple, `(a)` only a value in parentheses.
                _ if self.has_comma(o) => Place::List,
                _ => Place::None,
            },
            Token::LBracket => match before {
                Some(Token::Hash | Token::Bang | Token::Ident(_) | Token::Gt | Token::RParen | Token::RBracket | Token::This) => Place::None,
                _ => Place::List,
            },
            _ => {
                let head = &self.t[self.head(o)..o];
                let has = |x: &Token| head.iter().any(|h| h.0 == *x);
                let union = head.windows(2).any(|w| matches!((&w[0].0, &w[1].0), (Token::Ident(u), Token::Ident(_)) if u == "union"));
                if has(&Token::Use) || before == Some(&Token::ColonColon) {
                    Place::None
                } else if has(&Token::Fn) {
                    Place::Block
                } else if has(&Token::Struct) || union && brace(self.t, o) == Brace::Value {
                    Place::Fields
                } else if has(&Token::Enum) {
                    Place::List
                } else if has(&Token::Impl) || has(&Token::Trait) || has(&Token::Extern) {
                    Place::Block
                } else if around.is_some_and(|a| self.t[a].0 == Token::LBrace && self.t[self.head(a)..a].iter().any(|h| h.0 == Token::Enum)) {
                    Place::List // `Rect { f64 w, f64 h }`
                } else {
                    match brace(self.t, o) {
                        Brace::Value => Place::List,
                        Brace::Match => Place::Arms,
                        Brace::Block => Place::Block,
                    }
                }
            }
        }
    }

    fn has_comma(&self, o: usize) -> bool {
        let mut k = o + 1;
        while let Some(n) = self.next(k) {
            if self.t[k].0 == Token::Comma {
                return true;
            }
            k = n;
        }
        false
    }

    /// Whether the attribute at `i` stands between the `<` and `>` of a declaration.
    fn in_type_params(&self, i: usize) -> bool {
        let mut depth = 0;
        let mut k = i;
        while k > 0 {
            k -= 1;
            match &self.t[k].0 {
                Token::Gt => depth += 1,
                Token::Lt if depth > 0 => depth -= 1,
                Token::Lt => {
                    let word = |n: usize| k.checked_sub(n).map(|p| &self.t[p].0);
                    let union = matches!(word(2), Some(Token::Ident(u)) if u == "union");
                    return word(1) == Some(&Token::Impl) || matches!(word(1), Some(Token::Ident(_))) && (union || matches!(word(2), Some(Token::Fn | Token::Struct | Token::Enum | Token::Trait | Token::Type)));
                }
                Token::Semi | Token::LBrace | Token::RBrace | Token::LParen => return false,
                x if closes(x) => match self.pair[k] {
                    Some(o) => k = o,
                    None => return false,
                },
                _ => {}
            }
        }
        false
    }

    /// The `>` of the type arguments that start at `i`, when the `<` there is no comparison.
    fn type_arguments(&self, i: usize, declared: bool) -> Option<usize> {
        let Some(Token::Ident(name)) = i.checked_sub(1).and_then(|p| self.at(p)) else { return None };
        let mut depth = 0;
        let mut k = i;
        loop {
            match self.at(k)? {
                Token::Lt => depth += 1,
                Token::Gt => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                Token::Ident(_) | Token::ColonColon | Token::Comma | Token::Star | Token::Amp | Token::Const | Token::Mut | Token::Lifetime(_) | Token::Int(_) | Token::Fn => {}
                // (`List<u8, MAX * 2 + 1>`)
                Token::Plus | Token::Minus | Token::Slash | Token::Percent => {}
                x if opens(x) => k = self.pair[k]?,
                _ => return None,
            }
            k += 1;
        }
        let called = matches!(self.at(k + 1), Some(Token::LParen | Token::LBrace | Token::ColonColon));
        (declared || called || name.starts_with(char::is_uppercase)).then_some(k)
    }

    /// The end of a part of a list: the `,` after it or the bracket that closes the list.
    fn list_end(&self, start: usize, declared: bool, params: bool) -> Option<usize> {
        let mut k = start;
        loop {
            match self.at(k)? {
                Token::Comma => return Some(k),
                Token::Gt if params => return Some(k),
                x if closes(x) => return Some(k),
                Token::Semi => return None,
                Token::Lt => k = self.type_arguments(k, declared || params).map_or(k + 1, |g| g + 1),
                _ => k = self.next(k)?,
            }
        }
    }

    /// The token after the next `;`.
    fn past_semi(&self, start: usize) -> Option<usize> {
        let mut k = start;
        while self.at(k)? != &Token::Semi {
            k = self.next(k)?;
        }
        Some(k + 1)
    }

    /// The token after a declaration, a member or a statement.
    fn part_end(&self, start: usize) -> Option<usize> {
        let mut s = start;
        while self.at(s) == Some(&Token::Pub) {
            s += 1;
        }
        // What is declared decides whether it ends with `;` or with `}`.
        let mut k = s;
        let mut what = None;
        while let Some(x) = self.at(k) {
            match x {
                // (`fn` also starts a type and a lambda: `i32 fn(i32) f = g;`)
                Token::Fn if !matches!(self.at(k + 1), Some(Token::Ident(_) | Token::Copy)) => k += 1,
                Token::Use | Token::Fn | Token::Struct | Token::Enum | Token::Impl | Token::Trait => {
                    what = Some(x);
                    break;
                }
                Token::Ident(u) if u == "union" && matches!(self.at(k + 1), Some(Token::Ident(_))) && matches!(self.at(k + 2), Some(Token::LBrace | Token::Lt | Token::Where)) => {
                    what = Some(&Token::Struct);
                    break;
                }
                Token::Eq | Token::Semi | Token::LBrace => break,
                _ => match self.next(k) {
                    Some(n) => k = n,
                    None => break,
                },
            }
        }
        match what {
            Some(Token::Use) => return self.past_semi(s),
            Some(x) => {
                loop {
                    match self.at(k)? {
                        Token::Semi => return Some(k + 1),
                        // (`req match (a) { ... }`)
                        Token::LBrace if *x != Token::Fn || brace(self.t, k) != Brace::Match => break,
                        _ => k = self.next(k)?,
                    }
                }
                let end = self.pair[k]? + 1;
                // `enum Color { Red } = Red;`
                return if *x == Token::Enum && self.at(end) == Some(&Token::Eq) { self.past_semi(end) } else { Some(end) };
            }
            None => {}
        }
        // `extern "C" { ... }`
        if let (Some(Token::Extern), Some(Token::Str(_)), Some(Token::LBrace)) = (self.at(s), self.at(s + 1), self.at(s + 2)) {
            return Some(self.pair[s + 2]? + 1);
        }
        if self.is_compound(s) {
            let end = self.compound_end(s)?;
            return Some(if self.at(end) == Some(&Token::Semi) { end + 1 } else { end });
        }
        self.past_semi(s)
    }

    /// Whether a statement that ends with `}` starts at `s`.
    fn is_compound(&self, s: usize) -> bool {
        match self.at(s) {
            Some(Token::If | Token::While | Token::For | Token::Foreach | Token::Using | Token::Match | Token::Do | Token::LBrace) => true,
            Some(Token::Unsafe | Token::Const) => self.at(s + 1) == Some(&Token::LBrace),
            _ => false,
        }
    }

    fn compound_end(&self, s: usize) -> Option<usize> {
        let body = |k: usize| if self.is_compound(k) { self.compound_end(k) } else { self.past_semi(k) };
        match self.at(s)? {
            Token::LBrace => Some(self.pair[s]? + 1),
            Token::Unsafe | Token::Const => Some(self.pair[s + 1]? + 1),
            // `do { } while (x);`
            Token::Do => self.past_semi(self.next(s + 1)?),
            Token::If => {
                let k = s + 1 + (self.at(s + 1) == Some(&Token::Const)) as usize;
                let end = body(self.next(k)?)?;
                if self.at(end) == Some(&Token::Else) { body(end + 1) } else { Some(end) }
            }
            _ => body(self.next(s + 1)?),
        }
    }

    /// The token after what starts at `start`.
    fn end(&self, place: Place, start: usize, declared: bool) -> Option<usize> {
        match place {
            Place::Block => self.part_end(start),
            Place::Fields => self.past_semi(start),
            Place::List | Place::TypeParams => {
                let end = self.list_end(start, declared, place == Place::TypeParams)?;
                Some(if self.t[end].0 == Token::Comma { end + 1 } else { end })
            }
            Place::Arms => {
                let mut k = start;
                while self.at(k)? != &Token::FatArrow {
                    k = self.next(k)?;
                }
                let end = if self.at(k + 1) == Some(&Token::LBrace) { self.pair[k + 1]? + 1 } else { self.list_end(k + 1, false, false)? };
                Some(if self.at(end) == Some(&Token::Comma) { end + 1 } else { end })
            }
            Place::None => None,
        }
    }
}

/// `#![cfg(...)]` at the start of a file: its condition, for `leave_out`.
pub fn of_file(t: &[(Token, Span)]) -> Option<usize> {
    let word = |i: usize, x: Token| t.get(i).is_some_and(|y| y.0 == x);
    (word(0, Token::Hash) && word(1, Token::Bang) && word(2, Token::LBracket) && matches!(t.get(3), Some((Token::Ident(n), _)) if n == "cfg")).then_some(3)
}

/// The condition `cfg(...)` at `k`, whose attribute ends with `]` at `close`: its value.
fn value(t: &[(Token, Span)], k: usize, close: usize, set: &Setting, errors: &mut Vec<Diag>, warnings: &mut Vec<Diag>) -> bool {
    if t.get(k + 1).map(|x| &x.0) != Some(&Token::LParen) {
        let mut d = Diag::new(t[k].1.clone(), "`#[cfg(...)]` needs a condition in parentheses: `#[cfg(windows)]`");
        d.help(cfg::NAMES);
        errors.push(d);
        return true;
    }
    let (yes, next) = cfg::answer(t, k, set, errors, warnings);
    if next < close {
        errors.push(Diag::new(t[next].1.start..t[close - 1].1.end, "nothing can stand after the condition of `#[cfg(...)]`"));
    }
    yes
}

/// Leaves out the parts of a file whose condition does not hold, and takes away the
/// attributes `#[cfg(...)]` of the others.
pub fn leave_out(t: Tokens, set: &Setting, errors: &mut Vec<Diag>, warnings: &mut Vec<Diag>) -> Result {
    let whole = of_file(&t);
    let any = |w: &[(Token, Span)]| w[0].0 == Token::Hash && w[1].0 == Token::LBracket && matches!(&w[2].0, Token::Ident(n) if n == "cfg");
    if whole.is_none() && !t.windows(3).any(any) {
        return Result { tokens: t, ..Result::default() };
    }
    let r = Reader { pair: pairs(&t), t: &t };
    let mut out = Result::default();
    let mut left_out: Vec<Span> = Vec::new();
    // The conditions around, with the token after what they stand before.
    let mut around: Vec<(usize, Tokens)> = Vec::new();
    let mut i = 0;
    while of_file(&t[i..]).is_some() {
        let Some(close) = r.pair[i + 2] else { break };
        let yes = value(&t, i + 3, close, set, errors, warnings);
        around.push((t.len(), t[i + 3..close].to_vec()));
        let span = t[i].1.start..t[t.len() - 1].1.end;
        out.regions.push(Region { span: span.clone(), conditions: around.iter().map(|a| a.1.clone()).collect(), active: yes });
        i = close + 1;
        if !yes {
            left_out.push(span);
            i = t.len();
            break;
        }
    }
    let mut stack: Vec<usize> = Vec::new();
    while i < t.len() {
        around.retain(|a| a.0 > i);
        let Some(first) = r.attribute(i) else {
            if opens(&t[i].0) {
                stack.push(i);
            } else if closes(&t[i].0) {
                if let Some(k) = r.pair[i].and_then(|o| stack.iter().rposition(|&s| s == o)) {
                    stack.truncate(k);
                }
            }
            out.tokens.push(t[i].clone());
            i += 1;
            continue;
        };
        // All attributes before one part.
        let mut attrs = vec![(i, first)];
        while let Some(end) = r.attribute(attrs[attrs.len() - 1].1 + 1) {
            attrs.push((attrs[attrs.len() - 1].1 + 1, end));
        }
        let start = attrs[attrs.len() - 1].1 + 1;
        let mine: Vec<(usize, usize)> = attrs.iter().filter(|a| r.is_cfg(a.0)).copied().collect();
        if mine.is_empty() {
            out.tokens.extend_from_slice(&t[i..start]);
            i = start;
            continue;
        }
        let at = t[mine[0].0].1.start..t[mine[0].1].1.end;
        let mut yes = true;
        for (a, close) in &mine {
            // (as in Rust, a condition after one that does not hold is not looked at)
            yes = yes && value(&t, a + 2, *close, set, errors, warnings);
        }
        let mut place = r.inside(stack.last().copied(), stack.len().checked_sub(2).map(|k| stack[k]));
        let before = i.checked_sub(1).map(|p| &t[p].0);
        if matches!(before, Some(Token::Lt | Token::Comma)) && r.in_type_params(i) {
            place = Place::TypeParams;
        }
        let opened = i == 0 || stack.last() == Some(&(i - 1));
        let fits = opened
            || match place {
                Place::Block => matches!(before, Some(Token::Semi | Token::RBrace)) || matches!(before, Some(Token::RBracket)) && stack.is_empty(),
                Place::Fields => before == Some(&Token::Semi),
                Place::List => before == Some(&Token::Comma),
                Place::Arms => matches!(before, Some(Token::Comma | Token::RBrace)),
                Place::TypeParams => true,
                Place::None => false,
            };
        let nothing = t.get(start).is_none_or(|x| closes(&x.0) || matches!(x.0, Token::Comma | Token::Semi | Token::Else));
        if place == Place::None || !fits || nothing {
            let mut d = Diag::new(at, if nothing && fits { "there is nothing after this `#[cfg(...)]` that it could leave out" } else { "`#[cfg(...)]` cannot be written here" });
            d.help(PLACES);
            errors.push(d);
            // (it stays, so that nothing else is told about it)
            yes = true;
        }
        // The parameters of a function or a declared type: `<` starts type arguments there.
        let declared = stack.last().is_some_and(|&o| t[r.head(o)..o].iter().any(|x| matches!(x.0, Token::Fn | Token::Enum)));
        let end = r.end(place, start, declared).filter(|e| *e > start);
        let last = end.unwrap_or(start);
        let conditions: Vec<Tokens> = around.iter().map(|a| a.1.clone()).chain(mine.iter().map(|(a, close)| t[a + 2..*close].to_vec())).collect();
        let span = t[i].1.start..t[last - 1].1.end;
        out.regions.push(Region { span: span.clone(), conditions, active: yes || end.is_none() });
        if let (false, Some(end)) = (yes, end) {
            left_out.push(span);
            // The `,` before the last part of a list goes with it.
            if matches!(place, Place::List | Place::TypeParams) && matches!(t.get(end), Some((x, _)) if closes(x) || *x == Token::Gt) && matches!(out.tokens.last(), Some((Token::Comma, _))) {
                out.tokens.pop();
            }
            i = end;
            continue;
        }
        for (a, close) in &attrs {
            if !mine.contains(&(*a, *close)) {
                out.tokens.extend_from_slice(&t[*a..=*close]);
            }
        }
        around.extend(mine.iter().map(|(a, close)| (last, t[a + 2..*close].to_vec())));
        i = start;
    }
    if !left_out.is_empty() {
        out.twin = Some(Twin { tokens: without_attributes(&t, &r), left_out });
    }
    out
}

/// All tokens but the attributes: what they say does not matter in code that is left out.
fn without_attributes(t: &[(Token, Span)], r: &Reader) -> Tokens {
    let mut out = Vec::with_capacity(t.len());
    let mut i = 0;
    while i < t.len() {
        let end = match r.attribute(i) {
            None if t[i].0 == Token::Hash && r.at(i + 1) == Some(&Token::Bang) && r.at(i + 2) == Some(&Token::LBracket) => r.pair[i + 2],
            end => end,
        };
        match end {
            Some(end) => i = end + 1,
            None => {
                out.push(t[i].clone());
                i += 1;
            }
        }
    }
    out
}

impl Twin {
    /// The mistakes in the syntax of what was left out. `uses` takes the `use` declarations
    /// out of the tokens; `extra`: the names that the file knows without them.
    pub fn mistakes(&self, end: usize, extra: &ExtraNames, take_uses: &mut dyn FnMut(Tokens) -> (Tokens, Vec<Diag>)) -> Vec<Diag> {
        let (tokens, mut errors) = take_uses(self.tokens.clone());
        errors.retain(|d| self.left_out.iter().any(|s| s.contains(&d.span.start)));
        if !errors.is_empty() {
            return errors;
        }
        let tokens = self.simple(tokens);
        let parse = |extra: &ExtraNames| -> Vec<Diag> {
            let errors = parse_module(tokens.clone(), end, extra).err().unwrap_or_default();
            // (a mistake may be found only at the token after the part)
            let next = |s: &Span| tokens.iter().find(|t| t.1.start >= s.end).map_or(end, |t| t.1.start);
            errors.into_iter().filter(|d| self.left_out.iter().any(|s| s.start <= d.span.start && d.span.start <= next(s))).collect()
        };
        let first = parse(extra);
        if first.is_empty() {
            return first;
        }
        // The files of a `use` that is left out are not read (they may not even exist), so
        // the parser does not know which of the names here are types.
        let mut names: HashSet<String> = HashSet::default();
        let mut generic: HashSet<String> = HashSet::default();
        for (i, (t, s)) in tokens.iter().enumerate() {
            let Token::Ident(n) = t else { continue };
            if self.left_out.iter().any(|l| l.contains(&s.start)) {
                names.insert(n.clone());
                if matches!(tokens.get(i + 1), Some((Token::Lt, _))) && n.rsplit("::").next().is_some_and(|n| n.starts_with(char::is_uppercase)) {
                    generic.insert(n.clone());
                }
            }
        }
        for as_enum in [false, true] {
            let mut more = extra.clone();
            more.generics.extend(generic.iter().cloned());
            more.methods.extend(generic.iter().cloned());
            if as_enum { &mut more.enums } else { &mut more.structs }.extend(names.iter().filter(|n| n.rsplit("::").next().is_some_and(|n| n.starts_with(char::is_uppercase))).cloned());
            if parse(&more).is_empty() {
                return Vec::new();
            }
        }
        first
    }

    /// Without what the loader takes away before parsing: files that are included, `cfg(...)`
    /// as a value, `compileError(...)`, and paths as one name.
    fn simple(&self, t: Tokens) -> Tokens {
        let pair = pairs(&t);
        let mut out: Tokens = Vec::with_capacity(t.len());
        let mut i = 0;
        while i < t.len() {
            let call = matches!(t.get(i + 1), Some((Token::LParen, _))).then(|| pair[i + 1]).flatten();
            let start = t[i].1.start;
            let instead = match &t[i].0 {
                Token::IncludeStr => Some(Token::Str(String::new())),
                Token::IncludeBytes => Some(Token::Bytes(Vec::new().into())),
                Token::Ident(_) if cfg::is_cfg(&t, i) => Some(Token::True),
                _ => None,
            };
            if let (Some(x), Some(close)) = (instead, call) {
                out.push((x, start..t[close].1.end));
                i = close + 1;
                continue;
            }
            if let (Token::Ident(n), Some(close)) = (&t[i].0, call) {
                if n == "compileError" && matches!(t.get(close + 1), Some((Token::Semi, _))) && matches!(out.last(), None | Some((Token::Semi | Token::RBrace, _))) {
                    i = close + 2;
                    continue;
                }
            }
            // `::std::fs::File`, `fs::File`: up to the last name that starts with a small letter
            // and the one after it.
            let root = t[i].0 == Token::ColonColon && !matches!(out.last(), Some((Token::Ident(_) | Token::Gt | Token::RBracket | Token::RParen, _)));
            let mut k = i + root as usize;
            let mut path = String::new();
            while let (Some((Token::Ident(a), _)), Some((Token::ColonColon, _)), Some((Token::Ident(_), _))) = (t.get(k), t.get(k + 1), t.get(k + 2)) {
                if !a.starts_with(char::is_lowercase) || crate::types::Type::from_name(a).is_some() {
                    break;
                }
                path.push_str(a);
                path.push_str("::");
                k += 2;
            }
            match (path.is_empty(), t.get(k)) {
                (false, Some((Token::Ident(last), s))) => out.push((Token::Ident(path + last), start..s.end)),
                _ => {
                    k = i;
                    out.push(t[i].clone());
                }
            }
            i = k + 1;
        }
        out
    }
}

// ----- for editors -------------------------------------------------------------

/// The setting under which the code at `offset` of `src` is part of the program: `now`, or
/// the closest one to it.
pub fn setting_at(src: &str, offset: usize, now: &Setting) -> Option<Setting> {
    let tokens = crate::lexer::lex_loose(src);
    let found = leave_out(tokens.clone(), now, &mut Vec::new(), &mut Vec::new());
    let mut setting = now.clone();
    let mut regions = found.regions;
    // A part that is left out may have more conditions inside.
    for _ in 0..8 {
        let Some(r) = regions.iter().filter(|r| !r.active && r.span.start <= offset && offset <= r.span.end).max_by_key(|r| r.span.start) else { return Some(setting) };
        setting = setting.with(&r.conditions)?;
        regions = leave_out(tokens.clone(), &setting, &mut Vec::new(), &mut Vec::new()).regions;
    }
    None
}

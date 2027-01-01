//! Computations among the arguments of a generic type or function:
//! `List<u8, { MAX * 2 }>`, `List<u8, { seats(5) }>`.
//!
//! As in Rust only a number and a name stand there directly and everything else is in
//! `{ }`, because `<` and `>` are also comparisons. `find` says where such a computation
//! starts and how long it is, and the parser asks for it only where it reads type
//! arguments. One without `{ }` is found too, to say what is missing.

use crate::ast::Span;
use crate::lexer::Token;
use crate::tables::{HashMap, HashSet};

type Tokens = [(Token, Span)];

/// Where a computation starts (an offset in the source) and how many tokens it has.
pub type Found = HashMap<usize, usize>;

struct Scan<'a> {
    t: &'a Tokens,
    /// Names that take type arguments inside expressions.
    generics: &'a HashSet<String>,
    /// The other half of every `(`, `[`, `{`.
    pair: Vec<usize>,
    found: Vec<(usize, usize)>,
    /// Computations without `{ }`.
    bare: Vec<(usize, usize)>,
}

/// The computations in all the `<...>` behind a name.
pub fn find(t: &Tokens, generics: &HashSet<String>) -> Found {
    let mut s = Scan { t, generics, pair: pairs(t), found: Vec::new(), bare: Vec::new() };
    for i in 1..t.len() {
        if t[i].0 == Token::Lt && matches!(t[i - 1].0, Token::Ident(_)) {
            let kept = s.found.len();
            if s.args(i).is_none() {
                s.found.truncate(kept);
            }
        }
    }
    s.found.into_iter().map(|(i, n)| (t[i].1.start, n)).collect()
}

fn pairs(t: &Tokens) -> Vec<usize> {
    let mut pair = vec![0; t.len()];
    let mut open = Vec::new();
    for (i, (tok, _)) in t.iter().enumerate() {
        match tok {
            Token::LParen | Token::LParenAs | Token::LBracket | Token::LBracketLen | Token::LBrace => open.push(i),
            Token::RParen | Token::RBracket | Token::RBrace => {
                if let Some(o) = open.pop() {
                    (pair[o], pair[i]) = (i, o);
                }
            }
            _ => {}
        }
    }
    pair
}

impl Scan<'_> {
    fn at(&self, i: usize) -> Option<&Token> {
        self.t.get(i).map(|t| &t.0)
    }

    /// The token behind the bracket that opens at `i`.
    fn behind(&self, i: usize) -> Option<usize> {
        Some(self.pair[i] + 1).filter(|e| *e > i)
    }

    /// The `>` of the list that `<` at `lt` opens.
    ///
    /// A computation without `{ }` is noted (as a mistake) only when the list cannot be
    /// anything else: `f(a < b * 2, c > (d))` compares twice, also when something generic
    /// has the name `a`.
    fn args(&mut self, lt: usize) -> Option<usize> {
        let (mut bare, mut many, mut types) = (Vec::new(), false, false);
        let mut i = lt + 1;
        loop {
            // `Iterator<Item = T>`
            if matches!(self.at(i), Some(Token::Ident(_))) && self.at(i + 1) == Some(&Token::Eq) {
                i += 2;
            }
            types |= matches!(self.at(i), Some(Token::Ident(n)) if crate::types::Type::from_name(n).is_some());
            let kept = self.found.len();
            let simple = match self.at(i)? {
                Token::Int(_) => Some(i + 1),
                Token::Minus if matches!(self.at(i + 1), Some(Token::Int(_))) => Some(i + 2),
                _ => self.ty(i),
            };
            i = match simple.filter(|e| matches!(self.at(*e), Some(Token::Comma | Token::Gt))) {
                Some(e) => e,
                None => {
                    self.found.truncate(kept);
                    let e = self.computation(i)?;
                    if self.t[i].0 == Token::LBrace && self.behind(i) == Some(e) {
                        self.found.push((i, e - i));
                    } else {
                        bare.push((i, e - i));
                    }
                    e
                }
            };
            if self.at(i) == Some(&Token::Gt) {
                let certain = match self.at(i + 1) {
                    Some(Token::ColonColon | Token::LBrace) => true,
                    // `a < b * 2 > (c)` would compare a `bool`
                    Some(Token::LParen) => types || !many && bare.iter().all(|b| self.is_number(b.0, b.1)),
                    _ => false,
                };
                if certain {
                    self.found.extend(&bare);
                }
                self.bare.extend(bare);
                return Some(i);
            }
            many = true;
            i += 1;
        }
    }

    /// Whether the computation cannot be a part of a condition (`a < b && c > (d)`).
    fn is_number(&self, from: usize, n: usize) -> bool {
        let mut i = from;
        while i < from + n {
            match self.t[i].0 {
                Token::AndAnd | Token::OrOr | Token::Question | Token::Colon | Token::EqEq | Token::NotEq => return false,
                Token::LParen | Token::LParenAs | Token::LBracket | Token::LBracketLen | Token::LBrace => i = self.pair[i].max(i),
                _ => {}
            }
            i += 1;
        }
        true
    }

    /// The token behind a type.
    fn ty(&mut self, mut i: usize) -> Option<usize> {
        while matches!(self.at(i)?, Token::Amp | Token::AndAnd | Token::Star | Token::Const | Token::Mut | Token::Own | Token::Ref | Token::Lifetime(_) | Token::Extern | Token::Str(_)) {
            i += 1;
        }
        i = match self.at(i)? {
            Token::Ident(_) => {
                i += 1;
                while self.at(i) == Some(&Token::ColonColon) && matches!(self.at(i + 1), Some(Token::Ident(_))) {
                    i += 2;
                }
                if self.at(i) == Some(&Token::Lt) { self.args(i)? + 1 } else { i }
            }
            // `(A, B)`, `(*const u8)`
            Token::LParen => {
                let end = self.behind(i)?;
                let pointer = matches!(self.at(i + 1), Some(Token::Star | Token::Amp | Token::AndAnd));
                let mut tuple = false;
                let mut k = i + 1;
                while k + 1 < end {
                    match self.t[k].0 {
                        Token::Comma => tuple = true,
                        Token::LParen | Token::LParenAs | Token::LBracket | Token::LBracketLen | Token::LBrace => k = self.pair[k].max(k),
                        _ => {}
                    }
                    k += 1;
                }
                if !pointer && !tuple {
                    return None;
                }
                end
            }
            _ => return None,
        };
        loop {
            i = match self.at(i) {
                Some(Token::LBracket | Token::LBracketLen) => self.behind(i)?,
                Some(Token::Star | Token::Mut) => i + 1,
                Some(Token::Fn) if self.at(i + 1) == Some(&Token::LParen) => self.behind(i + 1)?,
                _ => return Some(i),
            }
        }
    }

    /// The `,` or `>` behind the computation at `from`.
    fn computation(&mut self, from: usize) -> Option<usize> {
        let mut i = from;
        loop {
            i = match self.at(i)? {
                Token::Comma | Token::Gt => return (i > from).then_some(i),
                Token::LParen | Token::LParenAs | Token::LBracket | Token::LBracketLen | Token::LBrace => self.behind(i)?,
                Token::RParen | Token::RBracket | Token::RBrace | Token::Semi | Token::Eq | Token::ColonEq | Token::FatArrow => return None,
                // `mem::sizeOf<Header>() * 2`
                Token::Ident(n) if self.at(i + 1) == Some(&Token::Lt) && self.generics.contains(n) => {
                    let kept = self.found.len();
                    match self.args(i + 1).filter(|e| matches!(self.at(e + 1), Some(Token::LParen | Token::ColonColon | Token::LBrace))) {
                        Some(e) => e + 1,
                        None => {
                            self.found.truncate(kept);
                            i + 1
                        }
                    }
                }
                _ => i + 1,
            }
        }
    }
}

/// `List<u8, MAX * 2> a`, where the parser found a mistake at `at`: the computation, which
/// needs `{ }`.
pub fn without_braces(t: &Tokens, generics: &HashSet<String>, methods: &HashSet<String>, at: usize) -> Option<Span> {
    let e = t.iter().position(|x| x.1.start == at)?;
    let mut s = Scan { t, generics, pair: pairs(t), found: Vec::new(), bare: Vec::new() };
    let named = |i: usize| matches!(&t[i].0, Token::Ident(n) if n.starts_with(char::is_uppercase) || generics.contains(n) || methods.contains(n));
    let lists = (1..e).rev().take_while(|i| t[*i].0 != Token::Semi).filter(|i| t[*i].0 == Token::Lt && named(i - 1));
    for lt in lists {
        s.bare.clear();
        // (`Buf<MAX * 2> b = x;` is read as two comparisons up to the `=`)
        if s.args(lt).is_some_and(|end| end + 3 > e) {
            if let Some((from, n)) = s.bare.first() {
                return Some(t[*from].1.start..t[from + n - 1].1.end);
            }
        }
    }
    None
}

/// Whether the mistake at `at` comes from a computation with a `>` that is not in `{ }`:
/// `List<u8, MAX > 10 ? 64 : 16>`, where the first `>` ended the list. Gives the place of
/// the computation (up to where it seems to end).
pub fn cut_off(t: &Tokens, generics: &HashSet<String>, at: usize) -> Option<Span> {
    let e = t.iter().position(|x| x.1.start == at)?;
    let mut s = Scan { t, generics, pair: pairs(t), found: Vec::new(), bare: Vec::new() };
    let lists: Vec<usize> = (0..e).rev().take_while(|i| !matches!(t[*i].0, Token::Semi)).filter(|i| t[*i].0 == Token::Lt && *i > 0 && matches!(t[i - 1].0, Token::Ident(_))).collect();
    let ends: Vec<Option<usize>> = lists.iter().map(|lt| s.args(*lt)).collect();
    for (&lt, end) in lists.iter().zip(&ends) {
        let Some(end) = end.filter(|end| *end < e) else { continue };
        // `MAX >> 1` (the second `>` does not end a list around this one)
        let shift = t[end + 1].0 == Token::Gt && t[end].1.end == t[end + 1].1.start && !ends.contains(&Some(end + 1)) && matches!(s.at(end + 2), Some(Token::Int(_) | Token::Ident(_) | Token::LParen));
        // `MAX > 10`, `MAX > MIN ?`
        let near = e - end == 1 || e - end == 2 && matches!(t[end + 1].0, Token::Ident(_));
        if !shift && !near {
            continue;
        }
        // The last argument starts behind the last `,` of the list.
        let mut from = lt + 1;
        let mut k = from;
        while k < end {
            match t[k].0 {
                Token::Comma => from = k + 1,
                Token::LParen | Token::LBracket | Token::LBrace => k = s.pair[k].max(k),
                Token::Lt => k = s.args(k).unwrap_or(k),
                _ => {}
            }
            k += 1;
        }
        let builtin = matches!(&t[from].0, Token::Ident(n) if crate::types::Type::from_name(n).is_some());
        // ... and there is another `>` that can end the list.
        let mut last = None;
        let mut k = end + 1 + shift as usize;
        while k < t.len() {
            match t[k].0 {
                Token::Gt => last = Some(k),
                Token::Semi | Token::Eq | Token::ColonEq | Token::Comma | Token::LBrace | Token::RBrace | Token::RParen | Token::RBracket => break,
                Token::LParen | Token::LBracket => k = s.pair[k].max(k),
                _ => {}
            }
            k += 1;
        }
        if let (Some(last), false) = (last, builtin) {
            return Some(t[from].1.start..t[last - 1].1.end);
        }
    }
    None
}

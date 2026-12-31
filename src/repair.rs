//! Parsing a file that is being written, for `flint complete`: the parser is the one of the
//! compiler, but where it finds a mistake, the tokens around it are left out or closed.
//!
//! The place of the cursor is the name `MARK` among the tokens. The function with it is
//! tried in several forms, from the text as it is to only the expression before the cursor
//! (`forms`). In the rest of the file a function with a mistake loses its body, so its
//! signature is still known, and anything else with a mistake is left out.

use crate::ast::{Program, Span};
use crate::lexer::Token;
use crate::parser::{parse_module, ExtraNames};

/// The name at the cursor. No program can write it.
pub const MARK: &str = "?here";

pub type Tokens = Vec<(Token, Span)>;

pub struct Text<'a> {
    pub src: &'a str,
    pub base: usize,
}

impl Text<'_> {
    /// The column of the token at `at` when it is the first one on its line.
    fn first_on_line(&self, at: usize) -> Option<usize> {
        let at = at.checked_sub(self.base)?;
        let before = self.src.get(..at)?;
        let line = &before[before.rfind('\n').map_or(0, |i| i + 1)..];
        line.trim().is_empty().then_some(line.len())
    }

    fn new_line_between(&self, a: usize, b: usize) -> bool {
        a <= b && a >= self.base && self.src.get(a - self.base..b - self.base).is_some_and(|s| s.contains('\n'))
    }
}

/// What a file gives, and where the declaration with the cursor is.
pub struct Repaired {
    pub program: Program,
    pub around: Option<Span>,
}

fn opens(t: &Token) -> bool {
    matches!(t, Token::LParen | Token::LBracket | Token::LBrace)
}

fn closes(t: &Token) -> bool {
    matches!(t, Token::RParen | Token::RBracket | Token::RBrace)
}

fn fits(open: &Token, close: &Token) -> bool {
    matches!((open, close), (Token::LParen, Token::RParen) | (Token::LBracket, Token::RBracket) | (Token::LBrace, Token::RBrace))
}

fn ends_statement(t: &Token) -> bool {
    matches!(t, Token::Semi | Token::LBrace | Token::RBrace)
}

pub fn is_mark(t: &Token) -> bool {
    matches!(t, Token::Ident(n) if n == MARK)
}

/// The brackets open before the token `to`.
pub fn open_at(t: &[(Token, Span)], to: usize) -> Vec<usize> {
    let mut stack: Vec<usize> = Vec::new();
    for (i, (tok, _)) in t.iter().enumerate().take(to) {
        if opens(tok) {
            stack.push(i);
        } else if closes(tok) {
            // (a bracket that was not closed ends with the one around it)
            if let Some(k) = stack.iter().rposition(|&o| fits(&t[o].0, tok)) {
                stack.truncate(k);
            }
        }
    }
    stack
}

/// The bracket that opens the one closed at `i`.
fn opening(t: &[(Token, Span)], i: usize) -> Option<usize> {
    let mut depth = 0;
    for k in (0..=i).rev() {
        if closes(&t[k].0) {
            depth += 1;
        } else if opens(&t[k].0) {
            depth -= 1;
            if depth == 0 {
                return Some(k);
            }
        }
    }
    None
}

/// The declarations of a file. When its brackets do not fit together, a declaration
/// starts where a line starts without a space.
fn items(t: &[(Token, Span)], text: &Text) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut stack: Vec<&Token> = Vec::new();
    let mut start = 0;
    let mut fit = true;
    for (i, (tok, _)) in t.iter().enumerate() {
        if opens(tok) {
            stack.push(tok);
        } else if closes(tok) && !stack.pop().is_some_and(|o| fits(o, tok)) {
            fit = false;
            break;
        }
        let ends = match tok {
            Token::Semi => true,
            Token::RBrace => !matches!(t.get(i + 1), Some((Token::Semi | Token::Eq, _))),
            _ => false,
        };
        if stack.is_empty() && ends {
            out.push(start..i + 1);
            start = i + 1;
        }
    }
    if fit && stack.is_empty() {
        if start < t.len() {
            out.push(start..t.len());
        }
        return out;
    }
    out.clear();
    start = 0;
    for i in 1..t.len() {
        let attribute = t[start].0 == Token::Hash && t[i - 1].0 == Token::RBracket;
        if text.first_on_line(t[i].1.start) == Some(0) && !closes(&t[i].0) && t[i].0 != Token::LBrace && !attribute {
            out.push(start..i);
            start = i;
        }
    }
    if start < t.len() {
        out.push(start..t.len());
    }
    out
}

/// The `{` of the function body around the token `m` of a declaration.
fn body_of(t: &[(Token, Span)], m: usize) -> Option<usize> {
    let stack = open_at(t, m);
    let first = *stack.first().filter(|&&i| t[i].0 == Token::LBrace)?;
    let head = |r: &[(Token, Span)], what: &[Token]| r.iter().any(|x| what.contains(&x.0));
    if head(&t[..first], &[Token::Impl, Token::Trait]) {
        return stack.get(1).copied().filter(|&i| t[i].0 == Token::LBrace);
    }
    (head(&t[..first], &[Token::Fn]) && !head(&t[..first], &[Token::Struct, Token::Enum])).then_some(first)
}

/// Whether the `{` at `i` starts a value (`Point { x = 1 }`), a `match`, or a block.
#[derive(PartialEq, Clone, Copy)]
pub enum Brace {
    Value,
    Match,
    Block,
}

pub fn brace(t: &[(Token, Span)], i: usize) -> Brace {
    match i.checked_sub(1).map(|p| &t[p].0) {
        Some(Token::RParen) if opening(t, i - 1).and_then(|o| o.checked_sub(1)).is_some_and(|k| t[k].0 == Token::Match) => Brace::Match,
        Some(Token::Ident(_) | Token::Gt) if !after_where(t, i) => Brace::Value,
        _ => Brace::Block,
    }
}

/// `where T : Shape {`: the `{` at `i` starts the body of a function (or of an `impl`).
fn after_where(t: &[(Token, Span)], i: usize) -> bool {
    let mut k = i;
    while let Some(p) = k.checked_sub(1) {
        match &t[p].0 {
            Token::Where => return true,
            Token::RParen | Token::RBracket => match opening(t, p) {
                Some(o) => k = o,
                None => return false,
            },
            x if ends_statement(x) || opens(x) => return false,
            _ => k = p,
        }
    }
    false
}

/// Closes the brackets `stack` after an expression that ends at the cursor
/// (`value` = false: after something that needs no `;`).
fn close(t: &[(Token, Span)], stack: &[usize], at: &Span, value: bool, out: &mut Tokens) {
    let mut push = |x: Token| out.push((x, at.end..at.end));
    let mut semi = value;
    for (n, &i) in stack.iter().enumerate().rev() {
        let before = i.checked_sub(1).map(|p| &t[p].0);
        match t[i].0 {
            Token::LBracket => {
                push(Token::RBracket);
                semi = true;
            }
            Token::LParen => {
                semi = true;
                if before == Some(&Token::For) {
                    let parts = (i + 1..t.len()).filter(|&k| t[k].0 == Token::Semi && open_at(t, k).last() == Some(&i)).count();
                    (parts..2).for_each(|_| push(Token::Semi));
                }
                push(Token::RParen);
                if matches!(before, Some(Token::If | Token::While | Token::For | Token::Foreach | Token::Using)) {
                    push(Token::LBrace);
                    push(Token::RBrace);
                    semi = false;
                } else if before == Some(&Token::Match) {
                    for x in [Token::LBrace, Token::Ident("_".into()), Token::FatArrow, Token::LBrace, Token::RBrace, Token::RBrace] {
                        push(x);
                    }
                    semi = i >= 2 && !ends_statement(&t[i - 2].0);
                }
            }
            _ => match brace(t, i) {
                Brace::Value => {
                    push(Token::RBrace);
                    semi = true;
                }
                Brace::Match => {
                    push(Token::RBrace);
                    let word = opening(t, i - 1).and_then(|o| o.checked_sub(1)).unwrap_or(0);
                    semi = word > 0 && !ends_statement(&t[word - 1].0);
                }
                Brace::Block => {
                    if semi {
                        push(Token::Semi);
                    }
                    push(Token::RBrace);
                    semi = false;
                    if before == Some(&Token::Do) {
                        for x in [Token::While, Token::LParen, Token::True, Token::RParen, Token::Semi] {
                            push(x);
                        }
                    } else if before == Some(&Token::FatArrow) {
                        // The body of a lambda, not of a `match` arm.
                        semi = n > 0 && !(t[stack[n - 1]].0 == Token::LBrace && brace(t, stack[n - 1]) == Brace::Match);
                    }
                }
            },
        }
    }
}

/// Where the expression that ends with the name at `m` starts (`a.b(1)[2].` + name).
fn chain_start(t: &[(Token, Span)], m: usize) -> usize {
    let mut k = m;
    while k > 0 && matches!(t[k - 1].0, Token::Dot | Token::ColonColon) {
        let mut j = k - 1;
        // The part before the dot, with its calls, indexes and type arguments.
        loop {
            let Some(p) = j.checked_sub(1) else { return j };
            match &t[p].0 {
                Token::RParen | Token::RBracket => match opening(t, p) {
                    Some(o) => j = o,
                    None => return j,
                },
                Token::RBrace if brace(t, opening(t, p).unwrap_or(0)) == Brace::Value => j = opening(t, p).unwrap_or(0),
                Token::Gt => {
                    let mut depth = 0;
                    let Some(o) = (0..=p).rev().find(|&x| {
                        depth += (t[x].0 == Token::Gt) as i32 - (t[x].0 == Token::Lt) as i32;
                        depth == 0
                    }) else {
                        return j;
                    };
                    j = o;
                }
                Token::Ident(_) | Token::This | Token::Copy | Token::Int(_) | Token::Float(_) | Token::Str(_) | Token::Char(_) | Token::Dollar => {
                    j = p;
                    break;
                }
                _ => break,
            }
        }
        if j == k - 1 {
            break; // `.x` of a `using` block
        }
        k = j;
    }
    k
}

/// The last token of what belongs to the mark (`MARK => { }` is a whole arm).
fn mark_end(t: &[(Token, Span)], m: usize) -> usize {
    if matches!(t.get(m + 1), Some((Token::FatArrow, s)) if s.start == t[m].1.end && s.is_empty()) {
        m + 3
    } else {
        m
    }
}

/// The declaration `t` with the cursor, in the forms worth trying.
fn forms(t: &[(Token, Span)], m: usize, text: &Text) -> Vec<Tokens> {
    let at = t[m].1.clone();
    let last = mark_end(t, m);
    let mut out = Vec::new();
    let whole = t.to_vec();
    let next = t.get(last + 1);
    let mut ended = whole.clone();
    ended.insert(last + 1, (Token::Semi, at.end..at.end));
    let new_line = next.is_none_or(|n| n.0 == Token::RBrace || text.new_line_between(at.end, n.1.start) && !matches!(n.0, Token::Dot | Token::RParen | Token::RBracket | Token::Comma | Token::LBrace));
    if new_line {
        out.push(ended);
        out.push(whole);
    } else {
        out.push(whole);
        out.push(ended);
    }
    let Some(body) = body_of(t, m) else { return out };

    // Where the function ends: its `}` stands under the line where it starts.
    let stack = open_at(t, m);
    let level = stack.iter().position(|&i| i == body).unwrap_or(0);
    let head = (0..body).rev().find(|&i| matches!(t[i].0, Token::Semi | Token::LBrace | Token::RBrace)).map_or(0, |i| i + 1);
    let indent = text.first_on_line(t[head].1.start);
    let mut depth = stack.len() - level;
    let balanced = (last + 1..t.len()).find(|&i| {
        depth = if opens(&t[i].0) { depth + 1 } else { depth - (closes(&t[i].0) && depth > 0) as usize };
        depth == 0
    });
    let under = |i: usize| t[i].0 == Token::RBrace && indent.is_some() && text.first_on_line(t[i].1.start) == indent;
    let one_line = !text.new_line_between(t[body].1.start, at.start);
    let end = balanced
        .filter(|&i| under(i) || one_line)
        .or_else(|| (last + 1..t.len()).find(|&i| under(i)))
        .or(balanced)
        .map_or(t.len(), |i| i + 1);
    let finish = |mut start: Tokens, inner: &[usize], from: &[(Token, Span)], value: bool| {
        close(from, inner, &at, value, &mut start);
        start.extend_from_slice(&t[end..]);
        // The end of the `impl` itself.
        let open = open_at(&start, start.len());
        let mut tail = Vec::new();
        close(&start, &open, &at, false, &mut tail);
        start.extend(tail);
        start
    };
    // Everything up to the cursor.
    out.push(finish(t[..=last].to_vec(), &stack[level..], t, last == m));
    // The line before it has no `;`.
    let chain = chain_start(t, m);
    if chain > 0 && !ends_statement(&t[chain - 1].0) && text.first_on_line(t[chain].1.start).is_some() {
        let mut cut = t[..chain].to_vec();
        cut.push((Token::Semi, t[chain].1.start..t[chain].1.start));
        cut.extend_from_slice(&t[chain..=last]);
        let inner = open_at(&cut, cut.len());
        out.push(finish(cut.clone(), &inner[level.min(inner.len())..], &cut, last == m));
    }
    // Only the expression at the cursor, in place of its statement.
    if last == m {
        for (n, &block) in stack.iter().enumerate().skip(level).rev().filter(|(_, &i)| t[i].0 == Token::LBrace && (i == body || brace(t, i) == Brace::Block)) {
            let start = (block + 1..chain).rev().find(|&k| ends_statement(&t[k].0) && open_at(t, k + 1).len() <= n + 1).map_or(block + 1, |k| k + 1);
            let mut cut = t[..start].to_vec();
            cut.extend_from_slice(&t[chain..=m]);
            out.push(finish(cut, &stack[level..=n], t, true));
        }
    }
    out
}

struct Parse<'a> {
    end: usize,
    extra: &'a ExtraNames,
}

impl Parse<'_> {
    /// The program, or the place of the first mistake.
    fn parse(&self, t: &[(Token, Span)]) -> Result<Program, usize> {
        parse_module(t.to_vec(), self.end, self.extra).map_err(|d| d.first().map_or(0, |d| d.span.start))
    }

    /// The declaration with the cursor in a form that has no mistake.
    fn with_mark(&self, t: &[(Token, Span)], m: usize, text: &Text) -> Option<Tokens> {
        let forms = forms(t, m, text);
        if let Some(f) = forms.iter().find(|f| self.parse(f).is_ok()) {
            return Some(f.clone());
        }
        forms.into_iter().skip(2).find_map(|f| self.without_mistakes(f, text))
    }

    /// `t` without the statements before the cursor that have a mistake.
    fn without_mistakes(&self, mut t: Tokens, text: &Text) -> Option<Tokens> {
        for _ in 0..24 {
            let Err(at) = self.parse(&t) else { return Some(t) };
            let m = t.iter().position(|x| is_mark(&x.0))?;
            let body = body_of(&t, m)?;
            let k = t.iter().position(|x| x.1.start >= at)?;
            let from = chain_start(&t, m);
            if k <= body || k > from {
                return None;
            }
            // The line before has no `;`.
            if !ends_statement(&t[k - 1].0) && text.first_on_line(t[k].1.start).is_some() {
                let mut more = t.clone();
                more.insert(k, (Token::Semi, t[k].1.start..t[k].1.start));
                if self.parse(&more).err().is_none_or(|e| e > t[k].1.start) {
                    t = more;
                    continue;
                }
            }
            // The statement is left out.
            let depth = open_at(&t, k).into_iter().filter(|&i| t[i].0 == Token::LBrace).count();
            let inside = |i: usize| open_at(&t, i).into_iter().filter(|&o| t[o].0 == Token::LBrace).count();
            let start = (body + 1..k).rev().find(|&i| ends_statement(&t[i].0) && inside(i + 1) <= depth).map_or(body + 1, |i| i + 1);
            let stop = (k..from).find(|&i| t[i].0 == Token::Semi && inside(i) <= depth || text.first_on_line(t[i].1.start).is_some() && i > k && inside(i) <= depth).map_or(from, |i| if t[i].0 == Token::Semi { i + 1 } else { i });
            if start >= stop {
                return None;
            }
            t.drain(start..stop);
        }
        None
    }

    /// A declaration without the function bodies that have a mistake.
    fn without_bodies(&self, t: &[(Token, Span)]) -> Option<Tokens> {
        let mut t = t.to_vec();
        for _ in 0..64 {
            let Err(at) = self.parse(&t) else { return Some(t) };
            let k = t.iter().rposition(|x| x.1.start <= at)?;
            // (a mistake may be found only at the `}`, or right after it)
            let body = [k, k.saturating_sub(1), k + 1].into_iter().find_map(|k| body_of(&t, k))?;
            let mut depth = 0;
            let end = (body..t.len()).find(|&i| {
                depth += opens(&t[i].0) as i32 - closes(&t[i].0) as i32;
                depth == 0
            })?;
            if end == body + 1 {
                return None;
            }
            t.drain(body + 1..end);
        }
        None
    }
}

/// Parses the tokens of a file; what cannot be parsed is left out.
pub fn parse(tokens: Tokens, end: usize, extra: &ExtraNames, text: &Text) -> Repaired {
    let p = Parse { end, extra };
    // (code made by generators comes after the file)
    let own = tokens.iter().position(|t| t.1.start >= text.base + text.src.len() && !is_mark(&t.0) && !t.1.is_empty()).unwrap_or(tokens.len());
    let (own, made) = tokens.split_at(own);
    let list = items(own, text);
    let here = own.iter().position(|t| is_mark(&t.0));
    let mut around = None;
    let mut parts: Vec<Tokens> = Vec::new();
    for r in &list {
        let item = &own[r.clone()];
        match here.filter(|m| r.contains(m)) {
            Some(m) => {
                around = Some(item[0].1.start..own.get(r.end).map_or(text.base + text.src.len() + 1, |t| t.1.start));
                parts.push(p.with_mark(item, m - r.start, text).unwrap_or_else(|| {
                    let mut rest = item.to_vec();
                    rest.remove(m - r.start);
                    rest
                }));
            }
            None => parts.push(item.to_vec()),
        }
    }
    let all = |parts: &[Tokens], made: &[(Token, Span)]| p.parse(&parts.iter().flatten().chain(made).cloned().collect::<Vec<_>>());
    if let Ok(program) = all(&parts, made) {
        return Repaired { program, around };
    }
    let parts: Vec<Tokens> = parts.iter().filter_map(|t| p.without_bodies(t)).collect();
    let program = all(&parts, made).or_else(|_| all(&parts, &[])).or_else(|_| p.parse(&[]));
    Repaired { program: program.ok().expect("an empty file has no mistakes"), around }
}

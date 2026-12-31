//! Lexer (tokenizer) built with `logos`.

use std::fmt;
use std::sync::Arc;

use logos::{FilterResult, Logos};

use crate::ast::Span;
use crate::error::Diag;

#[derive(Logos, Debug, Clone, PartialEq, Eq, Hash)]
#[logos(skip r"[ \t\r\n\f]+|//[^\n]*")]
pub enum Token {
    /// `/* ... */` – skipped like whitespace (never produced). Not nested, as in C#.
    #[token("/*", block_comment)]
    BlockComment,

    // Keywords
    #[token("if")]
    If,
    #[token("else")]
    Else,
    #[token("while")]
    While,
    #[token("for")]
    For,
    #[token("do")]
    Do,
    #[token("break")]
    Break,
    #[token("continue")]
    Continue,
    #[token("return")]
    Return,
    #[token("mut")]
    Mut,
    #[token("true")]
    True,
    #[token("false")]
    False,
    #[token("type")]
    Type,
    #[token("fn")]
    Fn,
    #[token("struct")]
    Struct,
    #[token("enum")]
    Enum,
    #[token("copy")]
    Copy,
    #[token("impl")]
    Impl,
    #[token("this")]
    This,
    #[token("own")]
    Own,
    #[token("ref")]
    Ref,
    #[token("match")]
    Match,
    #[token("try")]
    Try,
    #[token("foreach")]
    Foreach,
    #[token("in")]
    In,
    #[token("const")]
    Const,
    #[token("static")]
    Static,
    #[token("unsafe")]
    Unsafe,
    #[token("using")]
    Using,
    #[token("extern")]
    Extern,
    #[token("asm")]
    Asm,
    /// `includeStr("map.txt")`, `includeBytes("logo.png")` – the loader puts the
    /// content of the file in their place (see `modules::take_includes`).
    #[token("includeStr")]
    IncludeStr,
    #[token("includeBytes")]
    IncludeBytes,
    /// The content of a file named by `includeBytes` (made by the loader, never by the lexer).
    Bytes(Arc<[u8]>),
    #[token("undefined")]
    Undefined,
    #[token("trait")]
    Trait,
    #[token("where")]
    Where,
    #[token("use")]
    Use,
    #[token("pub")]
    Pub,
    #[token("as")]
    As,

    // Identifiers (type names such as `i32` or `void` are identifiers too)
    #[regex(r"[A-Za-z_][A-Za-z0-9_]*", |lex| lex.slice().to_string())]
    Ident(String),

    // Literals
    #[regex(r"[0-9][0-9_]*", |lex| lex.slice().to_string())]
    #[regex(r"0x[0-9a-fA-F][0-9a-fA-F_]*", |lex| lex.slice().to_string())]
    #[regex(r"0b[01][01_]*", |lex| lex.slice().to_string())]
    #[regex(r"0o[0-7][0-7_]*", |lex| lex.slice().to_string())]
    Int(String),
    /// `'A'`, `'\n'`, `'\u{1F600}'` – one Unicode scalar value.
    #[regex(r"'([^'\\\n]|\\[^\n]|\\x[0-9a-fA-F]{2}|\\u\{[0-9a-fA-F_]*\})'", |lex| unescape_char(lex.slice()))]
    Char(char),
    /// `b'A'`, `b'\xFF'` – one byte (`u8`).
    #[regex(r"b'([^'\\\n]|\\[^\n]|\\x[0-9a-fA-F]{2})'", |lex| unescape_byte(lex.slice()))]
    Byte(u8),
    /// `'a`, `'src` – the name of a lifetime (`&'a Player`, `string<'a>`).
    #[regex(r"'[A-Za-z_][A-Za-z0-9_]*", |lex| lex.slice()[1..].to_string())]
    Lifetime(String),
    /// `3.14`, `2.5e-3`, `1e9` – an exponent alone makes the number a float, like in Rust.
    #[regex(r"[0-9][0-9_]*\.[0-9][0-9_]*([eE][+-]?_*[0-9][0-9_]*)?", |lex| lex.slice().to_string())]
    #[regex(r"[0-9][0-9_]*[eE][+-]?_*[0-9][0-9_]*", |lex| lex.slice().to_string())]
    Float(String),
    #[regex(r#""([^"\\\n]|\\.)*""#, |lex| unescape(lex.slice()))]
    Str(String),

    // Operators and punctuation
    #[token(":=")]
    ColonEq,
    #[token("++")]
    PlusPlus,
    #[token("--")]
    MinusMinus,
    #[token("+=")]
    PlusEq,
    #[token("-=")]
    MinusEq,
    #[token("*=")]
    StarEq,
    #[token("/=")]
    SlashEq,
    #[token("%=")]
    PercentEq,
    #[token("::")]
    ColonColon,
    #[token("->")]
    Arrow,
    #[token(".")]
    Dot,
    #[token("..")]
    DotDot,
    /// `...` – more arguments (only in `extern "C"` functions).
    #[token("...")]
    Ellipsis,
    #[token("..<")]
    DotDotLt,
    /// `$` – the last index inside `[ ]`.
    #[token("$")]
    Dollar,
    #[token("[")]
    LBracket,
    #[token("]")]
    RBracket,
    #[token("=>")]
    FatArrow,
    #[token("?")]
    Question,
    #[token(":")]
    Colon,
    #[token("==")]
    EqEq,
    #[token("!=")]
    NotEq,
    #[token("<=")]
    Le,
    #[token(">=")]
    Ge,
    #[token("&&")]
    AndAnd,
    #[token("||")]
    OrOr,
    #[token("=")]
    Eq,
    #[token("<")]
    Lt,
    #[token(">")]
    Gt,
    #[token("+")]
    Plus,
    #[token("-")]
    Minus,
    #[token("*")]
    Star,
    #[token("/")]
    Slash,
    #[token("%")]
    Percent,
    #[token("!")]
    Bang,
    #[token("&")]
    Amp,
    #[token("|")]
    Pipe,
    #[token("^")]
    Caret,
    #[token("~")]
    Tilde,
    #[token("&=")]
    AmpEq,
    #[token("|=")]
    PipeEq,
    #[token("^=")]
    CaretEq,
    #[token("@")]
    At,
    #[token("#")]
    Hash,
    #[token("(")]
    LParen,
    /// The `(` of `(Type as Trait)::name`: the parser puts it there (see `mark_of_trait`).
    LParenAs,
    /// The `[` of a length `[MAX * 2]` in a type: also from the parser (see `mark_lengths`).
    LBracketLen,
    #[token(")")]
    RParen,
    #[token("{")]
    LBrace,
    #[token("}")]
    RBrace,
    #[token(",")]
    Comma,
    #[token(";")]
    Semi,
}

/// Skips a block comment up to the first `*/`. Without one the comment
/// runs to the end of the file, which is an error (reported by `lex`).
fn block_comment(lex: &mut logos::Lexer<Token>) -> FilterResult<(), ()> {
    let rest = lex.remainder();
    match rest.find("*/") {
        Some(i) => {
            lex.bump(i + 2);
            FilterResult::Skip
        }
        None => {
            lex.bump(rest.len());
            FilterResult::Error(())
        }
    }
}

/// Turns the source text of a string literal (with quotes) into its value.
fn unescape(raw: &str) -> Option<String> {
    let inner = &raw[1..raw.len() - 1];
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        out.push(char::from_u32(escape(&mut chars, false)?)?);
    }
    Some(out)
}

/// The character after a `\` (already read): `\n`, `\t`, `\r`, `\0`, `\\`,
/// `\"`, `\'`, `\x41` (at most 7F, or any byte when `byte`), `\u{1F600}`.
fn escape(chars: &mut std::iter::Peekable<std::str::Chars>, byte: bool) -> Option<u32> {
    Some(match chars.next()? {
        'n' => 10,
        't' => 9,
        'r' => 13,
        '0' => 0,
        '\\' => '\\' as u32,
        '"' => '"' as u32,
        '\'' => '\'' as u32,
        'x' => {
            let hex: String = [chars.next()?, chars.next()?].iter().collect();
            let v = u32::from_str_radix(&hex, 16).ok()?;
            if v > 0x7F && !byte {
                return None;
            }
            v
        }
        'u' if !byte => {
            if chars.next()? != '{' {
                return None;
            }
            let mut hex = String::new();
            loop {
                match chars.next()? {
                    '}' => break,
                    '_' => {}
                    h => hex.push(h),
                }
            }
            if hex.is_empty() || hex.len() > 6 {
                return None;
            }
            let v = u32::from_str_radix(&hex, 16).ok()?;
            char::from_u32(v)?;
            v
        }
        _ => return None,
    })
}

/// `'A'` as a character (`None` for a bad escape).
fn unescape_char(raw: &str) -> Option<char> {
    let inner = &raw[1..raw.len() - 1];
    let mut chars = inner.chars().peekable();
    let c = match chars.next()? {
        '\\' => char::from_u32(escape(&mut chars, false)?)?,
        c => c,
    };
    chars.next().is_none().then_some(c)
}

/// `b'A'` as a byte (only ASCII characters or escapes).
fn unescape_byte(raw: &str) -> Option<u8> {
    let inner = &raw[2..raw.len() - 1];
    let mut chars = inner.chars().peekable();
    let v = match chars.next()? {
        '\\' => escape(&mut chars, true)?,
        c if c.is_ascii() => c as u32,
        _ => return None,
    };
    chars.next().is_none().then_some(v as u8)
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Token::BlockComment => "comment",
            Token::Char(_) => "character literal",
            Token::Byte(_) => "byte literal",
            Token::Lifetime(_) => "lifetime",
            Token::If => "`if`",
            Token::Else => "`else`",
            Token::While => "`while`",
            Token::For => "`for`",
            Token::Do => "`do`",
            Token::Break => "`break`",
            Token::Continue => "`continue`",
            Token::Return => "`return`",
            Token::Mut => "`mut`",
            Token::True => "`true`",
            Token::False => "`false`",
            Token::Type => "`type`",
            Token::Fn => "`fn`",
            Token::Struct => "`struct`",
            Token::Enum => "`enum`",
            Token::Copy => "`copy`",
            Token::Impl => "`impl`",
            Token::This => "`this`",
            Token::Own => "`own`",
            Token::Ref => "`ref`",
            Token::Match => "`match`",
            Token::Try => "`try`",
            Token::Foreach => "`foreach`",
            Token::In => "`in`",
            Token::Const => "`const`",
            Token::Static => "`static`",
            Token::Unsafe => "`unsafe`",
            Token::Using => "`using`",
            Token::Extern => "`extern`",
            Token::Asm => "`asm`",
            Token::IncludeStr => "`includeStr`",
            Token::IncludeBytes | Token::Bytes(_) => "`includeBytes`",
            Token::Undefined => "`undefined`",
            Token::Trait => "`trait`",
            Token::Where => "`where`",
            Token::Use => "`use`",
            Token::Pub => "`pub`",
            Token::As => "`as`",
            Token::DotDot => "`..`",
            Token::Ellipsis => "`...`",
            Token::DotDotLt => "`..<`",
            Token::Dollar => "`$`",
            Token::LBracket | Token::LBracketLen => "`[`",
            Token::RBracket => "`]`",
            Token::ColonColon => "`::`",
            Token::Arrow => "`->`",
            Token::Dot => "`.`",
            Token::FatArrow => "`=>`",
            Token::Question => "`?`",
            Token::Colon => "`:`",
            Token::Ident(name) => return write!(f, "`{name}`"),
            Token::Int(v) | Token::Float(v) => return write!(f, "`{v}`"),
            Token::Str(_) => "string",
            Token::ColonEq => "`:=`",
            Token::PlusPlus => "`++`",
            Token::MinusMinus => "`--`",
            Token::PlusEq => "`+=`",
            Token::MinusEq => "`-=`",
            Token::StarEq => "`*=`",
            Token::SlashEq => "`/=`",
            Token::PercentEq => "`%=`",
            Token::Pipe => "`|`",
            Token::Caret => "`^`",
            Token::Tilde => "`~`",
            Token::AmpEq => "`&=`",
            Token::PipeEq => "`|=`",
            Token::CaretEq => "`^=`",
            Token::EqEq => "`==`",
            Token::NotEq => "`!=`",
            Token::Le => "`<=`",
            Token::Ge => "`>=`",
            Token::AndAnd => "`&&`",
            Token::OrOr => "`||`",
            Token::Eq => "`=`",
            Token::Lt => "`<`",
            Token::Gt => "`>`",
            Token::Plus => "`+`",
            Token::Minus => "`-`",
            Token::Star => "`*`",
            Token::Slash => "`/`",
            Token::Percent => "`%`",
            Token::Bang => "`!`",
            Token::Amp => "`&`",
            Token::At => "`@`",
            Token::Hash => "`#`",
            Token::LParen | Token::LParenAs => "`(`",
            Token::RParen => "`)`",
            Token::LBrace => "`{`",
            Token::RBrace => "`}`",
            Token::Comma => "`,`",
            Token::Semi => "`;`",
        };
        f.write_str(s)
    }
}

pub fn lex(src: &str) -> Result<Vec<(Token, Span)>, Vec<Diag>> {
    let mut tokens: Vec<(Token, Span)> = Vec::new();
    let mut errors = Vec::new();
    for (tok, span) in Token::lexer(src).spanned() {
        match tok {
            Ok(Token::Slash)
                if span.start > 0 && src.as_bytes()[span.start - 1] == b'*' && matches!(tokens.last(), Some((Token::Star, s)) if s.end == span.start) =>
            {
                // `*/` outside a comment
                let start = span.start - 1;
                tokens.pop();
                let mut d = Diag::new(start..span.end, "`*/` without a matching `/*`");
                d.label("this ends a comment that was never started");
                d.help("start the comment with `/*`, or delete this `*/` (block comments do not nest: the first `*/` already ended an outer comment)");
                errors.push(d);
            }
            Ok(t) => tokens.push((t, span)),
            Err(()) => {
                let text = &src[span.clone()];
                if text.starts_with("/*") {
                    let mut d = Diag::new(span.start..span.start + 2, "unterminated block comment");
                    d.label("this comment is never closed");
                    d.help("end the comment with `*/` (block comments do not nest: the first `*/` ends them)");
                    errors.push(d);
                    continue;
                }
                let mut d = if text.starts_with('"') {
                    Diag::new(span, "invalid string literal")
                } else {
                    Diag::new(span, format!("unexpected character `{text}`"))
                };
                d.label("not valid here");
                errors.push(d);
            }
        }
    }
    if errors.is_empty() {
        Ok(tokens)
    } else {
        Err(errors)
    }
}

/// The tokens of a file that is being written (`flint complete`): what is no token is left
/// out, and a text that is not closed ends with its line.
pub fn lex_loose(src: &str) -> Vec<(Token, Span)> {
    let mut tokens = Vec::new();
    let mut skip = 0;
    for (tok, span) in Token::lexer(src).spanned() {
        if span.start < skip {
            continue;
        }
        match tok {
            Ok(t) => tokens.push((t, span)),
            Err(()) if src[span.clone()].starts_with('"') => {
                skip = src[span.start..].find('\n').map_or(src.len(), |i| span.start + i);
                tokens.push((Token::Str(String::new()), span.start..skip));
            }
            Err(()) => {}
        }
    }
    tokens
}

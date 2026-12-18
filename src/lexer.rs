//! Lexer (tokenizer) built with `logos`.

use std::fmt;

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
    Int(String),
    #[regex(r"[0-9][0-9_]*\.[0-9][0-9_]*([eE][+-]?[0-9]+)?", |lex| lex.slice().to_string())]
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
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            '0' => out.push('\0'),
            '\\' => out.push('\\'),
            '"' => out.push('"'),
            _ => return None,
        }
    }
    Some(out)
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Token::BlockComment => "comment",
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
            Token::LBracket => "`[`",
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
            Token::LParen => "`(`",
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

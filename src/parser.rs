//! Parser built with `chumsky` (0.9) on top of the token stream from the lexer.

use chumsky::error::SimpleReason;
use chumsky::prelude::*;
use chumsky::Stream;
use crate::tables::{HashMap, HashSet};
use std::rc::Rc;

use crate::ast::*;
use crate::error::Diag;
use crate::lexer::Token;

thread_local! {
    /// Whether the errors of the parser say what they are about.
    static TELL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The parser of expressions, for the length in a type (`i32[MAX * 2]`): expressions
    /// contain types and types contain expressions.
    /// (Also for a computation among type arguments: `List<u8, { MAX * 2 }>`.)
    static LENGTH: std::cell::RefCell<Option<Recursive<'static, Token, Spanned<Expr>, PErr>>> = const { std::cell::RefCell::new(None) };
    /// The computations among type arguments, see `const_args`.
    static CALC: std::cell::RefCell<crate::const_args::Found> = std::cell::RefCell::default();
}

/// An error of the parser. Finding out that one form of the grammar does not fit makes an
/// error too, and a file without mistakes has thousands of those; nobody reads them. So a
/// file is first parsed with empty errors, and only one with a mistake is parsed again
/// with full ones (`parse_module`).
#[derive(Clone, Debug, PartialEq)]
struct PErr(Option<Box<Simple<Token>>>);

impl PErr {
    fn make(full: impl FnOnce() -> Simple<Token>) -> Self {
        PErr(TELL.get().then(|| Box::new(full())))
    }

    fn custom<M: ToString>(span: Span, msg: M) -> Self {
        Self::make(|| Simple::custom(span, msg))
    }
}

impl chumsky::Error<Token> for PErr {
    type Span = Span;
    type Label = &'static str;

    fn expected_input_found<I: IntoIterator<Item = Option<Token>>>(span: Span, expected: I, found: Option<Token>) -> Self {
        Self::make(|| Simple::expected_input_found(span, expected, found))
    }

    fn unclosed_delimiter(open: Span, delimiter: Token, span: Span, expected: Token, found: Option<Token>) -> Self {
        Self::make(|| Simple::unclosed_delimiter(open, delimiter, span, expected, found))
    }

    fn with_label(self, label: &'static str) -> Self {
        PErr(self.0.map(|e| Box::new(e.with_label(label))))
    }

    fn merge(self, other: Self) -> Self {
        PErr(match (self.0, other.0) {
            (Some(a), Some(b)) => Some(Box::new(a.merge(*b))),
            (a, b) => a.or(b),
        })
    }
}

/// Names of the enums declared in the program. The parser needs them to tell
/// `(Status)n` (a cast) and `Color::Red` (a variant) from other expressions.
type EnumNames = Rc<HashSet<String>>;

/// `[`, also one that `mark_lengths` marked.
fn open_bracket() -> impl Parser<Token, Token, Error = PErr> + Clone {
    just(Token::LBracket).or(just(Token::LBracketLen))
}

fn ident() -> impl Parser<Token, Spanned<String>, Error = PErr> + Clone {
    select! { Token::Ident(name) => name.clone() }
        .map_with_span(|name, span| (name, span))
        .labelled("identifier")
}

/// A variable name, including `this`.
fn name() -> impl Parser<Token, Spanned<String>, Error = PErr> + Clone {
    ident().or(just(Token::This).map_with_span(|_, span| ("this".to_string(), span)))
}

/// A tuple element after `.`: `0`, or `0.1` (the lexer reads `t.0.1` as `t`, `.`, `0.1`).
fn tuple_index() -> impl Parser<Token, Vec<Spanned<String>>, Error = PErr> + Clone {
    select! {
        Token::Int(v) => v.clone(),
        Token::Float(v) => v.clone(),
    }
    .map_with_span(|text: String, span: Span| {
        match text.split_once('.') {
            Some((a, b)) => {
                let mid = span.start + a.len();
                vec![(a.to_string(), span.start..mid), (b.to_string(), mid + 1..span.end)]
            }
            None => vec![(text, span)],
        }
    })
}

/// `x`, `p.x`, `p.pos.y`, `t.0`, `a[i]`, `m[r][c].x`
fn place<E>(expr: E) -> impl Parser<Token, Place, Error = PErr> + Clone
where
    E: Parser<Token, Spanned<Expr>, Error = PErr> + Clone,
{
    let field = just(Token::Dot)
        .ignore_then(ident().map(|i| vec![i]).or(tuple_index()))
        .map(|fs| fs.into_iter().map(Seg::Field).collect::<Vec<_>>());
    let index = expr
        .delimited_by(open_bracket(), just(Token::RBracket))
        .map_with_span(|i, span: Span| vec![Seg::Index(Box::new(i), span)]);
    // `.x` inside `using (p := ...) { }`: the `.` is left for `field`.
    let using_root = just(Token::Dot)
        .rewind()
        .map_with_span(|_, span: Span| (crate::ast::USING_DOT.to_string(), span.start..span.start + 1));
    name()
        .or(using_root)
        .then(field.or(index).repeated().flatten())
        .map(|(root, path)| Place { root, path })
}

/// `mut` / `own` in front of a parameter (or a parameter type in a function type).
fn mode() -> impl Parser<Token, Option<(Mode, Span)>, Error = PErr> + Clone {
    mut_word()
        .to(Mode::Mut)
        .or(just(Token::Own).to(Mode::Own))
        .map_with_span(|m, span| (m, span))
        .or_not()
}

/// The old `'a Player`, `'a mut Player`, `own 'a Token`: the new form of it.
pub(crate) fn new_lifetime_form(name: &str, mark: Mode, t: &TypeExpr) -> (String, Option<String>) {
    let lt = [(name.to_string(), 0..0)];
    let own = if mark == Mode::Own { "own " } else { "" };
    match t {
        TypeExpr::Named { name: n, .. } if n == "string" => (format!("{own}{}", crate::ast::with_lifetimes(&lt, t)), None),
        TypeExpr::Ptr { amp: true, .. } => (crate::ast::with_lifetimes(&lt, t), None),
        TypeExpr::Generic { args, .. } if mark != Mode::Mut && holds_text(args) => {
            // `'a Option<string>`: the text inside is what borrows.
            let mut t = t.clone();
            name_text(&mut t, &lt[0]);
            (format!("{own}{t}"), None)
        }
        TypeExpr::Named { .. } | TypeExpr::Generic { .. } if mark == Mode::Own => (
            format!("own {}", crate::ast::with_lifetimes(&lt, t)),
            matches!(t, TypeExpr::Generic { .. }).then(|| "a lifetime stands on the type that holds the borrow: `own Option<Token<'a>>`".to_string()),
        ),
        _ => {
            let borrow = format!("&'{name} {}{t}", if mark == Mode::Mut { "mut " } else { "" });
            let holds = (mark == Mode::Read && matches!(t, TypeExpr::Named { .. } | TypeExpr::Generic { .. })).then(|| format!("a type that holds a borrow itself is written `{}`", crate::ast::with_lifetimes(&lt, t)));
            (borrow, holds)
        }
    }
}

fn holds_text(args: &[Spanned<TypeExpr>]) -> bool {
    args.iter().any(|a| match &a.0 {
        TypeExpr::Named { name, .. } => name == "string",
        TypeExpr::Generic { args, .. } | TypeExpr::Tuple { elems: args, .. } => holds_text(args),
        _ => false,
    })
}

/// Writes the lifetime on every `string` in `t`.
fn name_text(t: &mut TypeExpr, lt: &Spanned<String>) {
    match t {
        TypeExpr::Named { name, .. } if name == "string" => {
            let inner = std::mem::replace(t, TypeExpr::Named { name: String::new(), mark: Mode::Read, legacy: None });
            *t = TypeExpr::Lifetime { names: vec![lt.clone()], inner: Box::new((inner, 0..0)) };
        }
        TypeExpr::Generic { args, .. } | TypeExpr::Tuple { elems: args, .. } => args.iter_mut().for_each(|a| name_text(&mut a.0, lt)),
        _ => {}
    }
}

/// `mut *mut u8 p`, `mut &'a Player p`: like in Rust the `mut` in front of a pointer
/// or a borrow belongs to the variable of the function (`mut p: &'a Player`).
fn is_rebind(m: &Option<(Mode, Span)>, t: &TypeExpr) -> bool {
    matches!(m, Some((Mode::Mut, _))) && matches!(plain_type(t), TypeExpr::Ptr { old: None, .. })
}

/// The type without the lifetimes written on it.
fn plain_type(t: &TypeExpr) -> &TypeExpr {
    match t {
        TypeExpr::Lifetime { inner, .. } => &inner.0,
        t => t,
    }
}

/// `mut *mut u8` where no variable of a body is declared (a function type, a function
/// without a body): the caller's pointer is lent by `&mut *mut u8`.
fn no_rebind(at: Span, t: &TypeExpr, what: &str) -> PErr {
    PErr::custom(at, format!("`mut` in front of `{t}` belongs to a variable, and {what} has none: write `{t}`, or `&mut {t}` to change the caller's variable"))
}

/// Notes on a pointer type written in an old way that it belongs to a variable
/// or parameter, so its error can show the whole new form (`mut *const u8`).
/// The old `mut*` counts as `mut`, so no second error follows.
fn old_ptr_slot(m: Option<(Mode, Span)>, ty: &mut Spanned<TypeExpr>) -> Option<(Mode, Span)> {
    let old_mut = ty.0.mark_ptr_slot(matches!(m, Some((Mode::Mut, _))));
    match m {
        None if old_mut => Some((Mode::Mut, ty.1.clone())),
        m => m,
    }
}

/// The `*` of an old pointer type after a glued `const` / `mut` (`const* mut u8 p`).
/// In `const *mut u8 P` and `mut *mut u8 p` the `*` belongs to the word after it,
/// and the first word is the keyword of a constant / of a variable that may change.
fn old_star() -> impl Parser<Token, Span, Error = PErr> + Clone {
    just(Token::Star)
        .map_with_span(|_, s: Span| s)
        .then(any().map_with_span(|_, s: Span| s).rewind())
        .try_map(|(star, next), span| if star.end < next.start { Ok(star) } else { Err(PErr::expected_input_found(span, None, None)) })
}

/// A keyword, but not when it is glued to the `*` of an old pointer type.
fn not_old_ptr(kw: Token) -> impl Parser<Token, (), Error = PErr> + Clone {
    just(kw)
        .map_with_span(|_, s: Span| s)
        .then(old_star().rewind().or_not())
        .try_map(|(k, star), span| match star {
            Some(st) if st.start == k.end => Err(PErr::expected_input_found(span, None, None)),
            _ => Ok(()),
        })
}

/// The keyword `const` (a constant, a `const fn`).
fn const_kw() -> impl Parser<Token, (), Error = PErr> + Clone {
    not_old_ptr(Token::Const)
}

/// The `mut` of a variable, a parameter or a type.
fn mut_word() -> impl Parser<Token, (), Error = PErr> + Clone {
    not_old_ptr(Token::Mut)
}

/// `i32`, `Count`, `own string`, `i32 fn(i32, mut i32)`, `i32 fn(i32) fn(bool)`
fn type_expr() -> impl Parser<Token, Spanned<TypeExpr>, Error = PErr> + Clone {
    // (declared by `program`, which defines it after the types)
    let length = LENGTH.with_borrow(|l| l.clone()).unwrap_or_else(Recursive::declare);
    recursive(|ty| {
        // `own T` / `mut T` (return types only). `ref T` and `ref mut T` are old
        // syntax, parsed only to report a helpful error.
        let old = just(Token::Ref)
            .to(OldType::Ref)
            .then(just(Token::Mut).or_not())
            .map(|(old, m)| (if m.is_some() { Mode::Mut } else { Mode::Read }, Some(old)));
        // `mut` in front of a type.
        let mark = just(Token::Own)
            .to(Mode::Own)
            .or(mut_word().to(Mode::Mut))
            .map(|m| (m, None));
        // `Result<i32, string>` – type arguments; `(i32, string)` – a tuple.
        let lifetime = select! { Token::Lifetime(n) => n.clone() }.map_with_span(|n, span: Span| (n, span));
        // `<'a, T>`: the lifetimes come first. (`'a string` is the old form of `string<'a>`,
        // so a lifetime is one of its own only before `,` and `>`.)
        let own_lt = lifetime.clone().then_ignore(just(Token::Comma).or(just(Token::Gt)).rewind());
        let type_args = own_lt
            .map(Err)
            .or(type_arg(ty.clone()).map(Ok))
            .separated_by(just(Token::Comma))
            .at_least(1)
            .delimited_by(just(Token::Lt), just(Token::Gt))
            .validate(|items: Vec<Result<Spanned<TypeExpr>, Spanned<String>>>, _span, emit| {
                let (mut lts, mut args) = (Vec::new(), Vec::new());
                for it in items {
                    match it {
                        Ok(a) => args.push(a),
                        Err(l) => {
                            if !args.is_empty() {
                                emit(PErr::custom(l.1.clone(), format!("lifetimes are written before the types: `<'{}, T>`", l.0)));
                            }
                            lts.push(l);
                        }
                    }
                }
                (lts, args)
            });
        let tuple = ty
            .clone()
            .separated_by(just(Token::Comma))
            .at_least(2)
            .allow_trailing()
            .delimited_by(just(Token::LParen), just(Token::RParen));
        // `(*mut i32)` – a pointer type in parentheses, for an array of pointers.
        let paren = ty
            .clone()
            .delimited_by(just(Token::LParen), just(Token::RParen))
            .try_map(|t: Spanned<TypeExpr>, span: Span| match plain_type(&t.0) {
                TypeExpr::Ptr { .. } => Ok(t),
                _ => Err(PErr::expected_input_found(span, None, None)),
            });
        #[derive(Clone)]
        enum Base {
            Named(String, Option<(Vec<Spanned<String>>, Vec<Spanned<TypeExpr>>)>),
            Tuple(Vec<Spanned<TypeExpr>>),
            Paren(Spanned<TypeExpr>),
        }
        // `T::Output`: an associated type of a type parameter.
        let base = ident()
            .then(just(Token::ColonColon).ignore_then(ident()).or_not())
            .map(|((name, span), assoc)| match assoc {
                Some((a, aspan)) => (format!("{name}::{a}"), span.start..aspan.end),
                None => (name, span),
            })
            .then(type_args.or_not())
            .map(|((name, _), args)| Base::Named(name, args))
            .or(tuple.map(Base::Tuple))
            .or(paren.map(Base::Paren));
        // `[3]` / `[]` after a type: an array / a slice.
        // The length is a number or the name of a global constant (`i32[MAX]`).
        // ... or of a constant of a type (`i32[Player::MAX]`).
        let dim = select! { Token::Int(v) => v.clone(), Token::Ident(v) => v.clone() }
            .then(just(Token::ColonColon).ignore_then(ident()).or_not())
            .map_with_span(|(v, of), span| (of.map_or(v.clone(), |(c, _)| format!("{v}::{c}")), span))
            // `i32[(Jan as Doctor)::SLOTS]`: written `JanʺDoctor::SLOTS` in the tree.
            .or(ident()
                .then_ignore(just(Token::As))
                .then(ident())
                .delimited_by(just(Token::LParenAs), just(Token::RParen))
                .then_ignore(just(Token::ColonColon))
                .then(ident())
                .map_with_span(|(((of, _), (tr, _)), (c, _)), span| (format!("{of}{}{tr}::{c}", crate::same_names::SAME_MARK), span)))
            .or_not()
            .delimited_by(open_bracket(), just(Token::RBracket))
            .map(|len| (len, None))
            // `i32[MAX * 2]`, `i32[seats(5)]`: a value known when compiling.
            .or(length
                .clone()
                .delimited_by(just(Token::LBracketLen), just(Token::RBracket))
                // (the loader puts the text of the length there, see `length_texts`)
                .map(|e: Spanned<Expr>| (Some(("...".to_string(), e.1.clone())), Some(Box::new(e)))))
            .map_with_span(|len, span: Span| (len, span));
        // `i32*`, `i32* mut` – the old postfix pointers, parsed only to explain them.
        let stars = just(Token::Star)
            .ignore_then(just(Token::Mut).or_not())
            .map_with_span(|m, span: Span| (m.is_some(), span))
            .repeated();
        // A type without pointers in front: `i32`, `Point[4]`, `(*const u8)[2]`.
        let core = base
            .map_with_span(|b, span| (b, span))
            .then(stars.clone())
            .then(dim.repeated())
            .then(stars)
            .map(|((((base, base_span), stars1), dims), stars2)| {
                let t = match base {
                    Base::Named(name, None) => TypeExpr::Named { name, mark: Mode::Read, legacy: None },
                    Base::Named(name, Some((lts, args))) => {
                        let t = if args.is_empty() { TypeExpr::Named { name, mark: Mode::Read, legacy: None } } else { TypeExpr::Generic { name, args, mark: Mode::Read } };
                        if lts.is_empty() { t } else { TypeExpr::Lifetime { names: lts, inner: Box::new((t, base_span.clone())) } }
                    }
                    Base::Tuple(elems) => TypeExpr::Tuple { elems, mark: Mode::Read },
                    Base::Paren(t) => t.0,
                };
                let legacy = !stars1.is_empty() || !stars2.is_empty();
                let mut t = (t, base_span.clone());
                for (writable, s) in stars1 {
                    t = (TypeExpr::Ptr { elem: Box::new(t), writable, amp: false, mark: Mode::Read, old: None }, base_span.start..s.end);
                }
                // `i32[2][3]` = 2 arrays of `i32[3]`: the last dimension is the innermost.
                let mut inner = t;
                let dims_end = dims.last().map(|d| d.1.end);
                for ((len, calc), _) in dims.into_iter().rev() {
                    inner = (
                        TypeExpr::Array {
                            elem: Box::new(inner),
                            len,
                            calc,
                            mark: Mode::Read,
                        },
                        base_span.start..dims_end.unwrap(),
                    );
                }
                let mut t = inner;
                for (writable, s) in stars2 {
                    t = (TypeExpr::Ptr { elem: Box::new(t), writable, amp: false, mark: Mode::Read, old: None }, base_span.start..s.end);
                }
                if legacy {
                    if let TypeExpr::Ptr { old, .. } = &mut t.0 {
                        *old = Some(OldPtr { form: OldPtrForm::Postfix, var_mut: false, slot: false });
                    }
                }
                t
            });
        // `*const i32`, `*mut *const u8`: every `*` has `const` or `mut` glued
        // behind it, which says whether what it points to may be changed.
        // Read left to right; the `*` applies to everything on its right
        // (`*const i32[4]` points to an array).
        let qual = just(Token::Const)
            .to(false)
            .or(just(Token::Mut).to(true))
            .map_with_span(|m, span: Span| (m, span));
        let star = just(Token::Star).map_with_span(|_, s: Span| s);
        // (the place of the `*` or `&`, whether the data may change, where that is
        // written, whether it is a borrow)
        let ptr_level = star.clone().then(qual.clone()).map(|(s, (m, q))| vec![(s, (m, q), false, None)]);
        // `&i32`, `&mut i32`: a borrow, like in Rust; `&&i32` is a borrow of a borrow.
        let amp_level = just(Token::Amp)
            .to(1)
            .or(just(Token::AndAnd).to(2))
            .map_with_span(|n, s: Span| (n, s))
            // `&'a i32`, `&'a mut i32`
            .then(lifetime.clone().or_not())
            .then(just(Token::Mut).or_not())
            .map(|(((n, s), lt), m): (((usize, Span), Option<Spanned<String>>), Option<Token>)| {
                (0..n).map(|i| (s.start + i..s.end, (m.is_some() && i + 1 == n, s.end..s.end), true, lt.clone().filter(|_| i + 1 == n))).collect::<Vec<_>>()
            });
        let level = ptr_level.or(amp_level);
        // The old `const* mut i32 p` / `mut* mut i32 p`, parsed only to explain it.
        let old_first = qual.then(old_star().rewind()).try_map(|((m, q), star), span: Span| {
            if q.end == star.start {
                Ok((m, q))
            } else {
                Err(PErr::expected_input_found(span, None, None))
            }
        });
        // A `*` without `const` / `mut` behind it is a type only after another
        // part of a pointer type: `(*p)[2]` and `(*p).x` are expressions.
        let new_ptr = level.clone().repeated().at_least(1).then(star.clone().or_not()).map(|(l, s)| (None, l.concat(), s));
        let old_ptr = old_first.then(level.repeated()).then(star.or_not()).map(|((o, l), s)| (Some(o), l.concat(), s));
        let prefix_ptr = old_ptr
            .or(new_ptr)
            .then(core.clone())
            .validate(|((old, levels, lone), core), _span, emit| {
                if lone.is_some() {
                    emit(PErr::custom(
                        core.1.clone(),
                        format!(
                            "say whether the data a pointer points to may change: write `*const {0}` (read only) or `*mut {0}` (may be written)",
                            core.0
                        ),
                    ));
                }
                (old, levels, core)
            })
            .map(|(old, levels, core): (Option<(bool, Span)>, Vec<(Span, (bool, Span), bool, Option<Spanned<String>>)>, Spanned<TypeExpr>)| {
                let end = core.1.end;
                let start = old.as_ref().map(|o| o.1.start);
                let spaced = levels.iter().any(|(star, (_, q), _, _)| star.end != q.start);
                let mut t = core;
                for (star, (writable, _), amp, lt) in levels.into_iter().rev() {
                    t = (TypeExpr::Ptr { elem: Box::new(t), writable, amp, mark: Mode::Read, old: None }, star.start..end);
                    if let Some(lt) = lt {
                        t = (TypeExpr::Lifetime { names: vec![lt], inner: Box::new(t) }, star.start..end);
                    }
                }
                if let TypeExpr::Ptr { old: o, .. } = &mut t.0 {
                    *o = match old {
                        Some((var_mut, _)) => Some(OldPtr { form: OldPtrForm::Qualified, var_mut, slot: false }),
                        None if spaced => Some(OldPtr { form: OldPtrForm::Spaced, var_mut: false, slot: false }),
                        None => None,
                    };
                }
                t.1.start = start.unwrap_or(t.1.start);
                t
            });
        // `'a Player`, `'a mut Player`, `own 'a Token`: the old way to write a
        // lifetime, parsed only to show the new one.
        let named = lifetime
            .clone()
            .or_not()
            .then(old.or(mark).or_not())
            .then(lifetime.or_not())
            .then(prefix_ptr.or(core))
            .validate(|(((lt1, prefix), lt2), t), _span, emit| {
                let mark = prefix.as_ref().map(|p| p.0).unwrap_or(Mode::Read);
                if let Some(l) = lt1.or(lt2) {
                    let (form, note) = new_lifetime_form(&l.0, mark, &t.0);
                    let note = note.map(|n| format!(" ({n})")).unwrap_or_default();
                    emit(PErr::custom(l.1.clone(), format!("a lifetime is written behind `&` or in `<>`, like in Rust: `{form}`{note}")));
                }
                (prefix, t)
            })
            .map_with_span(|(prefix, t), span: Span| {
                let (mark, legacy) = prefix.unwrap_or((Mode::Read, None));
                let mut t = t;
                if let (Some(old), TypeExpr::Named { legacy: l, .. }) = (legacy, &mut t.0) {
                    *l = Some(old);
                }
                // The mark belongs to the whole type, i.e. the outermost part.
                set_mark(&mut t.0, mark);
                (t.0, span)
            });

        let param_type = mode().then(ty).validate(|(m, mut t), _span, emit| {
            let m = old_ptr_slot(m, &mut t);
            if is_rebind(&m, &t.0) {
                emit(no_rebind(m.as_ref().map(|m| m.1.clone()).unwrap_or_default(), &t.0, "a function type"));
                return (Mode::Read, t);
            }
            (m.map(|m| m.0).unwrap_or(Mode::Read), t)
        });
        let param_types = param_type
            .separated_by(just(Token::Comma))
            .allow_trailing()
            .delimited_by(just(Token::LParen), just(Token::RParen));

        // Each `fn(...)` turns the type on its left into a function returning it.
        // When `=>` follows, the `fn(...)` belongs to a lambda, not to the type.
        let suffix = just(Token::Fn)
            .ignore_then(param_types)
            .then_ignore(just(Token::FatArrow).not().rewind())
            .map_with_span(|params, span: Span| (params, span));

        let plain = named.then(suffix.repeated()).foldl(
            |ret: Spanned<TypeExpr>, (params, span): (Vec<(Mode, Spanned<TypeExpr>)>, Span)| {
                let whole = ret.1.start..span.end;
                (
                    TypeExpr::Func {
                        ret: Box::new(ret),
                        params,
                        c_abi: false,
                    },
                    whole,
                )
            },
        );
        // `extern "C" i32 fn(i32)`: the outermost function is a C function,
        // like in the declaration `extern "C" i32 fn name(i32 x)`.
        extern_c()
            .map_with_span(|_, span: Span| span)
            .or_not()
            .then(plain)
            .try_map(|(ext, mut t), _span| {
                if let Some(ext) = ext {
                    match &mut t.0 {
                        TypeExpr::Func { c_abi, .. } => *c_abi = true,
                        _ => return Err(PErr::custom(ext, "`extern \"C\"` in a type must be followed by a function type, e.g. `extern \"C\" void fn(*mut void)`")),
                    }
                    t.1 = ext.start..t.1.end;
                }
                Ok(t)
            })
    })
    .labelled("type")
}

/// The `;` that ends a statement. When it is missing right before `}` (a
/// common slip in one-line blocks like `=> { return x * 2 }`), the statement is
/// still accepted and a clear error is reported instead of a confusing one.
fn end_semi() -> impl Parser<Token, (), Error = PErr> + Clone {
    just(Token::Semi).ignored().or(just(Token::RBrace)
        .rewind()
        .validate(|_, span: Span, emit| {
            emit(PErr::custom(
                span.start..span.start,
                "missing `;` – every statement ends with `;`, also the last one before `}`",
            ))
        })
        .ignored())
}

/// `[mut | own] type name`
fn param() -> impl Parser<Token, Param, Error = PErr> + Clone {
    const_kw()
        .map_with_span(|_, s: Span| s)
        .or_not()
        .then(mode())
        .map(|(c, m)| (m, c))
        .then(type_expr())
        .then(just(Token::Ellipsis).or_not())
        .then(ident())
        .map(|((((m, c), mut ty), dots), name)| {
            let m = old_ptr_slot(m, &mut ty);
            ((((m, c), ty), dots.is_some()), name)
        })
        .map(|((((m, const_span), mut ty), pack), name)| {
            // `own T fn() f`: a function is always copied, so `own` belongs to
            // what the function returns (a read parameter of type `own T fn()`).
            let m = match m {
                Some((Mode::Own, _)) if matches!(ty.0, TypeExpr::Func { .. }) => {
                    let mut ret = &mut ty.0;
                    while let TypeExpr::Func { ret: r, .. } = ret {
                        ret = &mut r.0;
                    }
                    set_mark(ret, Mode::Own);
                    None
                }
                m => m,
            };
            let rebind = is_rebind(&m, &ty.0);
            Param {
                mode: if rebind { Mode::Read } else { m.as_ref().map(|m| m.0).unwrap_or(Mode::Read) },
                rebind,
                mode_span: m.map(|m| m.1),
                ty,
                name,
                pack,
                const_span,
            }
        })
}

/// `[mut | own] type name, ...` without the parentheses
fn params_inner() -> impl Parser<Token, Vec<Param>, Error = PErr> + Clone {
    param().separated_by(just(Token::Comma)).allow_trailing()
}

/// `([mut | own] type name, ...)`
/// A function without a body has no variables that `mut` could stand for.
fn refuse_rebind(params: &mut [Param], emit: &mut dyn FnMut(PErr)) {
    for p in params.iter_mut().filter(|p| p.rebind) {
        p.rebind = false;
        emit(no_rebind(p.mode_span.clone().unwrap_or(p.ty.1.clone()), &p.ty.0, "a function without a body"));
    }
}

/// `extern "C"` (the only ABI for now).
/// The text of `asm(...)`: one or more strings separated by `,` (joined with newlines).
fn asm_text() -> impl Parser<Token, Spanned<String>, Error = PErr> + Clone {
    select! { Token::Str(s) => s }
        .separated_by(just(Token::Comma))
        .at_least(1)
        .map_with_span(|lines, span: Span| (lines.join("\n"), span))
        .labelled("assembler text `\"...\"`")
}

fn extern_c() -> impl Parser<Token, (), Error = PErr> + Clone {
    just(Token::Extern)
        .ignore_then(select! { Token::Str(s) => s })
        .validate(|s, span, emit| {
            if s != "C" {
                emit(PErr::custom(span, format!("unknown ABI \"{s}\"; only `extern \"C\"` is supported")));
            }
        })
}

fn params() -> impl Parser<Token, Vec<Param>, Error = PErr> + Clone {
    param()
        .separated_by(just(Token::Comma))
        .allow_trailing()
        .delimited_by(just(Token::LParen), just(Token::RParen))
        .labelled("parameters")
}


/// `<T, U, i32 N>` after the name of a function or `impl`.
fn generic_params() -> impl Parser<Token, Vec<GenericParam>, Error = PErr> + Clone {
    lt_generic_params().validate(|(lts, params), _span, emit| {
        if let Some((n, at)) = lts.first() {
            emit(PErr::custom(at.clone(), format!("a lifetime is declared by its first use here, so leave out `'{n}` in `<>` (only a `struct`, an `enum` or a `trait` declares its lifetimes)")));
        }
        params
    })
}

/// `<'a, 'b, T, i32 N>` after the name of a struct or an enum: its lifetimes, then its
/// type parameters.
fn lt_generic_params() -> impl Parser<Token, (Vec<Spanned<String>>, Vec<GenericParam>), Error = PErr> + Clone {
    ident()
        .then(ident().or_not())
        .then(just(Token::Ellipsis).or_not())
        .map(|((first, second), dots)| match second {
            Some(name) => GenericParam { name, const_ty: Some(first), pack: dots.is_some(), default: None },
            None => GenericParam { name: first, const_ty: None, pack: dots.is_some(), default: None },
        })
        .map(Ok)
        .or(lifetime().map(Err))
        .separated_by(just(Token::Comma))
        .at_least(1)
        .allow_trailing()
        .delimited_by(just(Token::Lt), just(Token::Gt))
        .validate(|items: Vec<Result<GenericParam, Spanned<String>>>, _span, emit| {
            let (mut lts, mut params) = (Vec::<Spanned<String>>::new(), Vec::new());
            for it in items {
                match it {
                    Ok(p) => params.push(p),
                    Err(l) => {
                        if !params.is_empty() {
                            emit(PErr::custom(l.1.clone(), format!("lifetimes are written before the type parameters: `<'{}, T>`", l.0)));
                        } else if l.0 == "static" {
                            emit(PErr::custom(l.1.clone(), "`'static` is the whole program; a declared lifetime needs another name"));
                        } else if lts.iter().any(|x| x.0 == l.0) {
                            emit(PErr::custom(l.1.clone(), format!("the lifetime `'{}` is declared twice", l.0)));
                        }
                        lts.push(l);
                    }
                }
            }
            (lts, params)
        })
        .labelled("type parameters `<T>`")
}

/// `'a`
fn lifetime() -> impl Parser<Token, Spanned<String>, Error = PErr> + Clone {
    select! { Token::Lifetime(n) => n }.map_with_span(|n, span: Span| (n, span))
}

/// Splits `<'a, T>` into its lifetimes, which come first, and the rest.
fn split_lts<T>(items: Vec<Result<T, Spanned<String>>>, emit: &mut dyn FnMut(PErr)) -> (Vec<Spanned<String>>, Vec<T>) {
    let (mut lts, mut rest) = (Vec::new(), Vec::new());
    for it in items {
        match it {
            Ok(t) => rest.push(t),
            Err(l) => {
                if !rest.is_empty() {
                    emit(PErr::custom(l.1.clone(), format!("lifetimes are written before types: `<'{}, T>`", l.0)));
                }
                lts.push(l);
            }
        }
    }
    (lts, rest)
}

/// `<'de, T, U = Self>` after the name of a trait.
#[allow(clippy::type_complexity)]
fn trait_params() -> impl Parser<Token, (Vec<Spanned<String>>, Vec<GenericParam>), Error = PErr> + Clone {
    ident()
        .then(ident().or_not())
        .then(just(Token::Eq).ignore_then(type_expr()).or_not())
        .map(|((first, second), default)| match second {
            Some(name) => GenericParam { name, const_ty: Some(first), pack: false, default },
            None => GenericParam { name: first, const_ty: None, pack: false, default },
        })
        .map(Ok)
        .or(lifetime().map(Err))
        .separated_by(just(Token::Comma))
        .at_least(1)
        .allow_trailing()
        .delimited_by(just(Token::Lt), just(Token::Gt))
        .validate(|items, _span, emit| {
            let (lts, ps) = split_lts(items, &mut |e| emit(e));
            for (i, l) in lts.iter().enumerate() {
                if l.0 == "static" {
                    emit(PErr::custom(l.1.clone(), "`'static` is the whole program; a declared lifetime needs another name"));
                } else if lts[..i].iter().any(|x| x.0 == l.0) {
                    emit(PErr::custom(l.1.clone(), format!("the lifetime `'{}` is declared twice", l.0)));
                }
            }
            for w in ps.windows(2) {
                if let (Some(_), None) = (&w[0].default, &w[1].default) {
                    emit(PErr::custom(w[1].name.1.clone(), "a parameter without a default cannot follow one with a default"));
                }
            }
            (lts, ps)
        })
        .labelled("type parameters `<T>`")
}

/// `T`, or `T::Output`, before the `:` of a bound.
fn bound_param() -> impl Parser<Token, Spanned<String>, Error = PErr> + Clone {
    ident().then(just(Token::ColonColon).ignore_then(ident()).or_not()).map(|((n, s), a)| match a {
        // `where T::Output : Printable`
        Some((a, aspan)) => (format!("{n}::{a}"), s.start..aspan.end),
        None => (n, s),
    })
}

/// `where T : Comparable, Printable where U : Copy` – any number of clauses.
fn where_clauses() -> impl Parser<Token, Vec<WhereClause>, Error = PErr> + Clone {
    just(Token::Where)
        .ignore_then(bound_param())
        .then_ignore(just(Token::Colon))
        .then(bounds())
        .map(|(param, items)| where_clause(param, items))
        .repeated()
}

/// One trait of a bound: its name and what stands in its `<>`.
type Bound = (Spanned<String>, BoundArgs);

/// Lifetimes, type arguments and associated types.
type BoundArgs = (Vec<Spanned<String>>, Vec<Spanned<TypeExpr>>, Vec<(Spanned<String>, Spanned<TypeExpr>)>);

fn where_clause(param: Spanned<String>, items: Vec<Bound>) -> WhereClause {
    let mut w = WhereClause { param, traits: Vec::new(), trait_args: Vec::new(), lts: Vec::new(), assoc: Vec::new() };
    for (t, (lts, args, assoc)) in items {
        w.traits.push(t);
        w.lts.push(lts);
        w.trait_args.push(args);
        w.assoc.push(assoc);
    }
    w
}

/// `Printable, Borrow<Q>, Iterator<Item = T>, bool Fn(i32)` after the `:` of a bound.
fn bounds() -> impl Parser<Token, Vec<Bound>, Error = PErr> + Clone {
    let special = fn_bound().or(static_bound()).map(|(t, a)| (t, (Vec::new(), a, Vec::new())));
    special.or(ident().then(bound_args().or_not()).map(|(t, a)| (t, a.unwrap_or_default())))
    .separated_by(just(Token::Comma))
    .at_least(1)
}

/// `<'a>`, `<Q>`, `<Item = T>`: lifetimes and type arguments of a trait in a bound, then
/// associated types.
fn bound_args() -> impl Parser<Token, BoundArgs, Error = PErr> + Clone {
    let assoc = ident().then_ignore(just(Token::Eq)).then(type_expr()).map(Err);
    assoc
        .or(type_arg(type_expr()).map(Ok))
        .map(Ok)
        .or(lifetime().map(Err))
        .separated_by(just(Token::Comma))
        .at_least(1)
        .delimited_by(just(Token::Lt), just(Token::Gt))
        .validate(|items, _span, emit| {
            let (lts, items) = split_lts(items, &mut |e| emit(e));
            let (mut args, mut assoc) = (Vec::new(), Vec::new());
            for it in items {
                match it {
                    Ok(a) if assoc.is_empty() => args.push(a),
                    Ok((_, at)) => emit(PErr::custom(at, "type arguments are written before associated types: `Trait<T, Item = U>`")),
                    Err(a) => assoc.push(a),
                }
            }
            (lts, args, assoc)
        })
}

/// `where F : 'static`: the value borrows nothing that ends before the program does.
fn static_bound() -> impl Parser<Token, (Spanned<String>, Vec<Spanned<TypeExpr>>), Error = PErr> + Clone {
    select! { Token::Lifetime(n) => n }.validate(|n, span: Span, emit| {
        if n != "static" {
            emit(PErr::custom(span.clone(), format!("a type parameter can only be bound by `'static`, not by `'{n}`")));
        }
        ((crate::types::STATIC.to_string(), span), Vec::new())
    })
}

/// `req i < a.len, a.len > 0 ens result >= 0` – the contract of a function, after
/// `where`. `req` and `ens` are words only here, so anything can have these names.
fn contracts<E>(cond: E) -> impl Parser<Token, Contracts, Error = PErr> + Clone
where
    E: Parser<Token, Spanned<Expr>, Error = PErr> + Clone,
{
    let word = select! {
        Token::Ident(n) if n == "req" => false,
        Token::Ident(n) if n == "ens" => true,
    };
    let none = just(Token::LBrace).or(just(Token::Semi)).rewind().to(Vec::new());
    word.map_with_span(|ens, at: Span| (ens, at))
        .then(none.or(cond.separated_by(just(Token::Comma)).at_least(1)))
        .repeated()
        .validate(|parts, _span, emit| {
            let mut c = Contracts::default();
            for ((ens, at), conds) in parts {
                let word = if ens { "ens" } else { "req" };
                let end = conds.last().map_or(at.end, |e: &Spanned<Expr>| e.1.end);
                if conds.is_empty() {
                    emit(PErr::custom(at.clone(), format!("`{word}` needs a condition; `{word} true` asks for nothing")));
                } else if !(if ens { &c.ens } else { &c.req }).is_empty() {
                    emit(PErr::custom(at.clone(), format!("`{word}` is written only once; separate its conditions with `,`")));
                } else if !ens && !c.ens.is_empty() {
                    emit(PErr::custom(at.clone(), "`req` is written before `ens`"));
                }
                c.span = Some(c.span.map_or(at.start, |s| s.start)..end);
                if ens { &mut c.ens } else { &mut c.req }.extend(conds);
            }
            c
        })
}

/// Contracts where their meaning is not decided yet.
fn refuse_contracts(c: &mut Contracts, what: &str, emit: &mut dyn FnMut(PErr)) {
    if let Some(at) = std::mem::take(c).span {
        emit(PErr::custom(at, format!("{what} cannot have `req` or `ens` yet; only functions and methods of a plain `impl` can")));
    }
}

/// `bool Fn(i32)`, `own U FnMut(T)`: what can be called, with the result in front
/// like in the type `bool fn(i32)`, which is kept as the argument of the trait.
fn fn_bound() -> impl Parser<Token, (Spanned<String>, Vec<Spanned<TypeExpr>>), Error = PErr> + Clone {
    let name = ident().try_map(|(n, at), span: Span| {
        if crate::types::FN_TRAITS.iter().any(|t| t.rsplit("::").next() == Some(n.as_str())) {
            Ok((n, at))
        } else {
            Err(PErr::expected_input_found(span, None, None))
        }
    });
    let param = mode().then(type_expr()).validate(|(m, mut t), _span, emit| {
        let m = old_ptr_slot(m, &mut t);
        if is_rebind(&m, &t.0) {
            emit(no_rebind(m.as_ref().map(|m| m.1.clone()).unwrap_or_default(), &t.0, "a function type"));
            return (Mode::Read, t);
        }
        (m.map(|m| m.0).unwrap_or(Mode::Read), t)
    });
    type_expr()
        .then(name)
        .then(param.separated_by(just(Token::Comma)).allow_trailing().delimited_by(just(Token::LParen), just(Token::RParen)))
        .map_with_span(|((ret, name), params), span: Span| (name, vec![(TypeExpr::Func { ret: Box::new(ret), params, c_abi: false }, span)]))
}

const CALC_MSG: &str = "a computation among type arguments must stand in `{ }`";
const CALC_HELP: &str = "only a number and a name stand there directly: `List<u8, 16>`, `List<u8, MAX>`, but `List<u8, { MAX * 2 }>`, `List<u8, { seats(5) }>`";

/// One argument in `<...>`: a type (`ty`), or a number for a constant parameter: `16`,
/// `{ MAX * 2 }`, `{ seats(5) }`.
fn type_arg<P>(ty: P) -> impl Parser<Token, Spanned<TypeExpr>, Error = PErr> + Clone
where
    P: Parser<Token, Spanned<TypeExpr>, Error = PErr> + Clone,
{
    let expr = LENGTH.with_borrow(|l| l.clone()).unwrap_or_else(Recursive::declare);
    let named = |name: String, span: Span| (TypeExpr::Named { name, mark: Mode::Read, legacy: None }, span);
    let number = just(Token::Minus).or_not().then(select! { Token::Int(v) => v.clone() }).map_with_span(move |(minus, v), span: Span| match minus {
        None => named(v, span),
        Some(_) => {
            let v = Box::new((Expr::Int(v), span.start + 1..span.end));
            (TypeExpr::Value { text: "...".to_string(), calc: Box::new((Expr::Unary(UnOp::Neg, v), span.clone())) }, span)
        }
    });
    // `const_args::find` knows where a computation starts and how long it is.
    let calc = any()
        .rewind()
        .try_map(|_, span: Span| CALC.with_borrow(|c| c.get(&span.start).copied()).ok_or_else(|| PErr::expected_input_found(span, None, None)))
        .then_with(|n| any().map_with_span(|t: Token, s: Span| (t, s)).repeated().exactly(n))
        .validate(move |mut tokens: Vec<(Token, Span)>, span: Span, emit| {
            let zero = |s: &Span| (TypeExpr::Value { text: "...".to_string(), calc: Box::new((Expr::Int("0".to_string()), s.clone())) }, s.clone());
            if tokens[0].0 != Token::LBrace || tokens[tokens.len() - 1].0 != Token::RBrace {
                emit(PErr::custom(span.clone(), CALC_MSG));
                return zero(&span);
            }
            tokens.remove(0);
            // `{ MAX * 2; }`
            if let Some(i) = tokens.iter().position(|t| t.0 == Token::Semi) {
                let last = i + 2 == tokens.len();
                emit(PErr::custom(tokens[i].1.clone(), match last {
                    true => "the computation in `{ }` is a value, so no `;` stands behind it: remove the `;`",
                    false => "only one computation can stand in `{ }` among type arguments, without a `;`; for more steps call a `const fn`",
                }));
                return zero(&span);
            }
            // `{ N }` is the same as `N`.
            match &tokens[..tokens.len() - 1] {
                [(Token::Int(n) | Token::Ident(n), at)] => return named(n.clone(), at.clone()),
                [(Token::Ident(of), a), (Token::ColonColon, _), (Token::Ident(n), b)] => return named(format!("{of}::{n}"), a.start..b.end),
                _ => {}
            }
            let end = tokens.last().map_or(span.end, |t| t.1.end);
            let value = match expr.clone().then_ignore(just(Token::RBrace)).then_ignore(chumsky::primitive::end()).parse(Stream::from_iter(end..end + 1, tokens.into_iter())) {
                Ok(e) => e,
                Err(errors) => {
                    errors.into_iter().for_each(&mut *emit);
                    (Expr::Int("0".to_string()), span.clone())
                }
            };
            // (the loader puts the text there, as for the length of an array)
            (TypeExpr::Value { text: "...".to_string(), calc: Box::new(value) }, span)
        });
    calc.or(ty).or(number)
}

/// Type arguments in an expression: `<i32>`, `<u8, 16>`.
fn type_args() -> impl Parser<Token, Vec<Spanned<TypeExpr>>, Error = PErr> + Clone {
    type_arg(type_expr())
        .separated_by(just(Token::Comma))
        .at_least(1)
        .delimited_by(just(Token::Lt), just(Token::Gt))
}

/// `<'de, T>` in the header of an `impl`; no type arguments give `None`.
#[allow(clippy::type_complexity)]
fn lt_type_args() -> impl Parser<Token, (Vec<Spanned<String>>, Option<Vec<Spanned<TypeExpr>>>), Error = PErr> + Clone {
    type_arg(type_expr())
        .map(Ok)
        .or(lifetime().map(Err))
        .separated_by(just(Token::Comma))
        .at_least(1)
        .delimited_by(just(Token::Lt), just(Token::Gt))
        .validate(|items, _span, emit| {
            let (lts, args) = split_lts(items, &mut |e| emit(e));
            (lts, Some(args).filter(|a| !a.is_empty()))
        })
}

/// The error for the old `Point.origin()`, `Color.Red`, `i32.parse(s)`.
const TYPE_DOT_MSG: &str = "Flint uses `::` for things of a type (`.` is for values)";

/// Marks the `(` of every `(Type as Trait)::name`, so that the parser looks for a type only
/// there: trying one behind each `(` would take very long in nested parentheses.
fn mark_of_trait(tokens: &mut [(Token, Span)]) {
    // The open parentheses, with whether `as` stands directly inside.
    let mut open: Vec<(usize, bool)> = Vec::new();
    for i in 0..tokens.len() {
        match tokens[i].0 {
            Token::LParen => open.push((i, false)),
            Token::As => {
                if let Some(o) = open.last_mut() {
                    o.1 = true;
                }
            }
            Token::RParen => {
                if let (Some((start, true)), Some((Token::ColonColon, _))) = (open.pop(), tokens.get(i + 1)) {
                    tokens[start].0 = Token::LParenAs;
                }
            }
            _ => {}
        }
    }
}

/// Marks the `[` that can begin the length `[MAX * 2]` of a type, so that the parser looks
/// for a length only there: every `a[i + 1] = x;` would be read twice otherwise. The mark
/// is only a hint, for an expression it is an ordinary `[`.
fn mark_lengths(tokens: &mut [(Token, Span)], types: &[&HashSet<String>]) {
    // For every bracket the place of its other half.
    let mut open: Vec<usize> = Vec::new();
    let mut other: HashMap<usize, usize> = HashMap::default();
    for (i, t) in tokens.iter().enumerate() {
        match t.0 {
            Token::LBracket => open.push(i),
            Token::RBracket => {
                if let Some(start) = open.pop() {
                    other.insert(start, i);
                    other.insert(i, start);
                }
            }
            _ => {}
        }
    }
    let marked: Vec<usize> = other
        .iter()
        .filter(|(start, end)| {
            // A number or a name is no expression to look for (`i32[MAX]`, `i32[Player::MAX]`).
            let simple = **end <= **start + 2 || **end == **start + 4 && tokens[**start + 2].0 == Token::ColonColon;
            if start > end || simple {
                return false;
            }
            // The `[` of an attribute, `#[ignore = "slow"] void fn f()` or `#![..]`, is no length.
            let before = |n: usize| start.checked_sub(n).map(|b| &tokens[b].0);
            if before(1) == Some(&Token::Hash) || before(1) == Some(&Token::Bang) && before(2) == Some(&Token::Hash) {
                return false;
            }
            // What stands in front of all the `[ ]` and behind them: `i32[2][MAX * 2] a`.
            let (mut first, mut last) = (**start, **end);
            while let Some(&f) = first.checked_sub(1).and_then(|b| other.get(&b)).filter(|f| **f < first) {
                first = f;
            }
            while let Some(&l) = other.get(&(last + 1)).filter(|l| **l > last) {
                last = l;
            }
            let of = match first.checked_sub(1).map(|b| &tokens[b].0) {
                Some(Token::Ident(n)) => n.starts_with(char::is_uppercase) || crate::types::Type::from_name(n).is_some() || types.iter().any(|t| t.contains(n)),
                _ => false,
            };
            of || matches!(tokens.get(last + 1).map(|t| &t.0), Some(Token::Ident(_) | Token::Fn | Token::Gt))
        })
        .map(|(start, _)| *start)
        .collect();
    for start in marked {
        tokens[start].0 = Token::LBracketLen;
    }
}

/// `x as i32`, `p := h as Pilot;`: `as` only chooses a trait, in front of `.` or `::`.
const AS_MSG: &str = "`as` only chooses a trait, directly before `.` or `::`";

/// The trait `Pilot`, `Teacher<Math>` behind `as`.
fn chosen_trait(t: Spanned<TypeExpr>) -> Option<(Spanned<String>, Vec<Spanned<TypeExpr>>)> {
    match t.0 {
        TypeExpr::Lifetime { inner, .. } => chosen_trait(*inner),
        TypeExpr::Named { name, mark: Mode::Read, .. } if crate::types::Type::from_name(&name).is_none() => Some(((name, t.1), Vec::new())),
        TypeExpr::Generic { name, args, mark: Mode::Read } => Some(((name, t.1), args)),
        _ => None,
    }
}

/// The error for `value as T` (what it could mean depends on the type).
fn wrong_as(value: Spanned<Expr>, ty: Spanned<TypeExpr>, enums: &HashSet<String>) -> Spanned<Expr> {
    let span = value.1.start..ty.1.end;
    let text = match &value.0 {
        Expr::Var(n) | Expr::Int(n) | Expr::Float(n) => n.clone(),
        _ => "(...)".to_string(),
    };
    let to_enum = matches!(&ty.0, TypeExpr::Named { name, .. } if enums.contains(name));
    if to_enum || chosen_trait(ty.clone()).is_none() {
        let e = (Expr::Cast { ty: (crate::ast::type_expr_text(&ty.0), ty.1.clone()), inner: Box::new(value) }, span.clone());
        let help = format!("a value is converted with the type in front of it: `({}){text}`", type_expr_text(&ty.0));
        return (legacy("`as` does not convert values", help, e), span);
    }
    let shown = type_expr_text(&ty.0);
    let help = format!("write `({text} as {shown}).method(...)` for a value, or `(Type as {shown})::NAME` for a type; `as` makes no new value that could be kept");
    let inner = (Expr::PtrCast { ty, inner: Box::new(value) }, span.clone());
    (legacy(AS_MSG, help, inner), span)
}

fn legacy(msg: &str, help: String, inner: Spanned<Expr>) -> Expr {
    Expr::Legacy {
        msg: msg.to_string(),
        help,
        inner: Box::new(inner),
    }
}

enum Suffix {
    Call(Vec<Spanned<Expr>>, Span),
    /// `[i]`, `[lo..hi]`, `[lo..<hi]` with the span of the brackets.
    Bracket(Spanned<Expr>, Option<(bool, Spanned<Expr>)>, Span),
    /// `.name` / `.name(args)`; the flag marks the old `->`.
    /// (the type arguments of `.name<T>(args)` are apart)
    Member(Spanned<String>, bool, Vec<Spanned<TypeExpr>>, Option<(Vec<Spanned<Expr>>, Span)>),
    /// `.0`, `.0.1`
    TupleIndex(Vec<Spanned<String>>),
    /// `::name` / `::name(args)` – a function or variant of a type.
    Path(Spanned<String>, Vec<Spanned<TypeExpr>>, Option<(Vec<Spanned<Expr>>, Span)>),
}

/// A lambda whose return type has no `own` / `mut` yet.
fn lambda_takes_mark(e: &Spanned<Expr>) -> bool {
    match &e.0 {
        Expr::Lambda(f) => !f.by_move && matches!(
            f.ret.0,
            TypeExpr::Named { mark: Mode::Read, .. }
                | TypeExpr::Tuple { mark: Mode::Read, .. }
                | TypeExpr::Generic { mark: Mode::Read, .. }
                | TypeExpr::Array { mark: Mode::Read, .. }
                | TypeExpr::Ptr { mark: Mode::Read, .. }
        ),
        _ => false,
    }
}

fn set_mark(t: &mut TypeExpr, m: Mode) {
    match t {
        TypeExpr::Named { mark, .. }
        | TypeExpr::Tuple { mark, .. }
        | TypeExpr::Generic { mark, .. }
        | TypeExpr::Array { mark, .. }
        | TypeExpr::Ptr { mark, .. } => *mark = m,
        TypeExpr::Func { .. } | TypeExpr::Value { .. } => {}
        TypeExpr::Lifetime { inner, .. } => set_mark(&mut inner.0, m),
    }
}

/// Takes the `own` / `mut` written before a type off it (on a global, `mut`
/// belongs to the variable) and returns it.
fn take_mark(t: &mut TypeExpr) -> Mode {
    match t {
        TypeExpr::Named { mark, .. } | TypeExpr::Tuple { mark, .. } | TypeExpr::Generic { mark, .. } | TypeExpr::Array { mark, .. } | TypeExpr::Ptr { mark, .. } => {
            std::mem::replace(mark, Mode::Read)
        }
        TypeExpr::Func { .. } | TypeExpr::Value { .. } => Mode::Read,
        TypeExpr::Lifetime { inner, .. } => take_mark(&mut inner.0),
    }
}

fn bin(lhs: Spanned<Expr>, (op, rhs): (BinOp, Spanned<Expr>)) -> Spanned<Expr> {
    let span = lhs.1.start..rhs.1.end;
    (Expr::Binary(Box::new(lhs), op, Box::new(rhs)), span)
}

/// `tail` is the expression at the open end of another one (`c ? a : tail`, `=> tail`).
/// With `braces` false, `Name { x = 1 }` is not a value outside of `( )` and `[ ]`: a
/// condition of a contract stands right before the `{` of the body (like `if` in Rust).
#[allow(clippy::too_many_arguments)]
fn expr_parser<E, T, B, R>(expr: E, tail: T, braces: bool, block: B, raw_block: R, enums: EnumNames, generics: EnumNames, structs: EnumNames, methods: EnumNames) -> impl Parser<Token, Spanned<Expr>, Error = PErr> + Clone
where
    E: Parser<Token, Spanned<Expr>, Error = PErr> + Clone + 'static,
    T: Parser<Token, Spanned<Expr>, Error = PErr> + Clone + 'static,
    B: Parser<Token, Block, Error = PErr> + Clone + 'static,
    R: Parser<Token, Block, Error = PErr> + Clone + 'static,
{
    let brace = just(Token::LBrace).try_map(move |t, span: Span| if braces { Ok(t) } else { Err(PErr::expected_input_found(span, None, None)) });
    let literal = select! {
        Token::Int(v) => Expr::Int(v.clone()),
        Token::Float(v) => Expr::Float(v.clone()),
        Token::Str(v) => Expr::Str(v.clone()),
        // `includeBytes("logo.png")` borrows an array: `&[...]` (spans are set below).
        Token::Bytes(b) => Expr::AddrOf { mutable: false, raw: false, inner: Box::new((Expr::Bytes(b.clone()), 0..0)) },
        Token::Char(c) => Expr::Char(c),
        // `b'A'` is the number 65 of type `u8` (spans are set below).
        Token::Byte(b) => Expr::Cast { ty: ("u8".to_string(), 0..0), inner: Box::new((Expr::Int(b.to_string()), 0..0)) },
        Token::True => Expr::Bool(true),
        Token::False => Expr::Bool(false),
        Token::Undefined => Expr::Undefined,
    }
    .labelled("value");

    // `match (day) { Sat => "free", _ => "work" }`
    let match_expr = match_parts(expr.clone(), raw_block).validate(|(value, mut arms), _span: Span, emit| {
        arms.iter_mut().for_each(|a| settle_arm(a, true, emit));
        Expr::Match { value: Box::new(value), arms }
    });
    // `ret fn(params) => { ... }` or `ret fn(params) => expr`
    let lambda_body = block.or(tail.clone().map(|e: Spanned<Expr>| {
        let span = e.1.clone();
        vec![(Stmt::Return(Some(e)), span)]
    }));
    let lambda = type_expr()
        .then_ignore(just(Token::Fn))
        .then(params())
        .then_ignore(just(Token::FatArrow))
        .then(lambda_body);
    // `move own String fn() => ...` takes the variables it uses. (`move` is a word
    // only here, so a function or a variable can have this name.)
    let moving = ident()
        .try_map(|(n, _), span: Span| if n == "move" { Ok(()) } else { Err(PErr::expected_input_found(span, None, None)) })
        .ignore_then(just(Token::Own).to(Mode::Own).or(just(Token::Mut).to(Mode::Mut)).map_with_span(|m, span: Span| (m, span)).or_not())
        .then(lambda.clone())
        .map(|(mark, ((mut ret, params), body))| {
            if let Some((m, at)) = mark {
                set_mark(&mut ret.0, m);
                ret.1 = at.start..ret.1.end;
            }
            (true, ((ret, params), body))
        });
    let lambda = moving
        .or(lambda.map(|l| (false, l)))
        .map_with_span(|(by_move, ((ret, params), body)), span| {
            Expr::Lambda(Box::new(Func {
                this_lt: None,
            this_amp: false,
                is_const: false,
                by_move,
                is_unsafe: false,
                track_caller: false,
                c_abi: false,
                intrinsic: false,
            variadic: false,
            c_export: false,
            export: false,
            section: None,
            panic_handler: false,
            test: None,
                ret,
                name: ("<lambda>".to_string(), span),
                generics: Vec::new(),
                params,
                wheres: Vec::new(),
                contracts: Contracts::default(),
                checks: Vec::new(),
                trusted: None,
                body,
            }))
        });

    // `Point { x = 1, y = 2 }`
    let field_init = ident()
        .then_ignore(just(Token::Eq))
        .then(expr.clone());
    let struct_lit = ident()
        .then(
            field_init
                .separated_by(just(Token::Comma))
                .allow_trailing()
                .delimited_by(brace.clone(), just(Token::RBrace)),
        )
        .map(|(name, fields)| Expr::StructLit { name, targs: Vec::new(), fields });

    // `max<i32>(...)`, `Pair<i32, string> { ... }`, `List<u8, 16>::empty()` –
    // only names of generic functions and structs take `<...>` here, so `a < b`
    // stays a comparison.
    let generic_name = ident().try_map(move |(name, span), span2: Span| {
        if generics.contains(&name) {
            Ok((name, span))
        } else {
            Err(PErr::expected_input_found(span2, None, None))
        }
    });
    let generic_fields = ident()
        .then_ignore(just(Token::Eq))
        .then(expr.clone())
        .separated_by(just(Token::Comma))
        .allow_trailing()
        .delimited_by(brace.clone(), just(Token::RBrace));
    let enums_ref = enums.clone();
    let generic_ref = generic_name
        .then(type_args())
        .then(
            generic_fields
                .clone()
                .map(Ok)
                .or(just(Token::ColonColon).to(false).or(just(Token::Dot).to(true)).then(ident().then(type_args().then_ignore(just(Token::LParen).rewind()).or_not())).then(generic_fields.or_not()).map(Err))
                .or_not(),
        )
        .map_with_span(move |((name, targs), rest), span: Span| match rest {
            // `Option<i32>::None`, `Tree<i32>::Node { ... }` – a variant of a generic enum.
            Some(Err(((old, (variant, fn_targs)), fields))) if enums_ref.contains(&name.0) => {
                let help = format!("write `{}<...>::{}`", name.0, variant.0);
                let e = Expr::Variant {
                    ty: name,
                    targs,
                    variant,
                    fn_targs: fn_targs.unwrap_or_default(),
                    args: match fields {
                        Some(f) => VariantArgs::Named(f),
                        None => VariantArgs::None,
                    },
                };
                if old {
                    legacy(TYPE_DOT_MSG, help, (e, span))
                } else {
                    e
                }
            }
            Some(Err(((_, (fname, _)), Some(_)))) => Expr::Path { ty: name, targs, name: fname, fn_targs: Vec::new() },
            Some(Ok(fields)) => Expr::StructLit { name, targs, fields },
            Some(Err(((old, (fname, fn_targs)), None))) => {
                let help = format!("write `{}<...>::{}`", name.0, fname.0);
                let e = Expr::Path { ty: name, targs, name: fname, fn_targs: fn_targs.unwrap_or_default() };
                if old {
                    legacy(TYPE_DOT_MSG, help, (e, span))
                } else {
                    e
                }
            }
            None => Expr::GenericFn { name, targs },
        });

    // `Shape::Rect { w = 2.0, h = 3.0 }` – a variant with named fields
    // (`Shape.Rect { ... }` is the old form, parsed only to explain it).
    let enums_lit = enums.clone();
    let enum_name = ident().try_map(move |(name, span), span2: Span| {
        if enums_lit.contains(&name) {
            Ok((name, span))
        } else {
            Err(PErr::expected_input_found(span2, None, None))
        }
    });
    let variant_lit = enum_name
        .then(just(Token::ColonColon).to(false).or(just(Token::Dot).to(true)))
        .then(ident())
        .then(
            ident()
                .then_ignore(just(Token::Eq))
                .then(expr.clone())
                .separated_by(just(Token::Comma))
                .allow_trailing()
                .delimited_by(brace.clone(), just(Token::RBrace)),
        )
        .map_with_span(|(((ty, old), variant), fields), span: Span| {
            let help = format!("write `{}::{} {{ ... }}`", ty.0, variant.0);
            let e = Expr::Variant {
                ty,
                targs: Vec::new(),
                variant,
                fn_targs: Vec::new(),
                args: VariantArgs::Named(fields),
            };
            if old {
                legacy(TYPE_DOT_MSG, help, (e, span))
            } else {
                e
            }
        });

    // `None` is the empty case of the built-in `Option`.
    let var = name().map(|(name, span)| {
        if name == "None" {
            Expr::Variant { ty: ("Option".to_string(), span.clone()), targs: Vec::new(), variant: (name, span), fn_targs: Vec::new(), args: VariantArgs::None }
        } else {
            Expr::Var(name)
        }
    });
    // `mut x`, `mut p.pos` – lend for changing
    // Old syntax, parsed only to explain the new one.
    let old_move = just(Token::At)
        .ignore_then(name())
        .map(|(n, span)| {
            legacy(
                "Flint has no `@` any more",
                format!("write `own {n}` to give the value away"),
                (Expr::Own(Box::new((Expr::Var(n), span.clone()))), span),
            )
        });
    // `++i`, `--p.x`, `i++`, `p.x--`
    let inc_op = just(Token::PlusPlus)
        .to(true)
        .or(just(Token::MinusMinus).to(false));
    let prefix_inc = inc_op
        .clone()
        .then(place(expr.clone()))
        .map(|(increment, place)| Expr::IncDec {
            place,
            increment,
            prefix: true,
        });
    let postfix_inc = place(expr.clone())
        .then(inc_op.clone())
        .map(|(place, increment)| Expr::IncDec {
            place,
            increment,
            prefix: false,
        });

    // `(*p)++`, `++(*p)` – through a pointer.
    let paren_deref = expr
        .clone()
        .delimited_by(just(Token::LParen), just(Token::RParen))
        .try_map(|e: Spanned<Expr>, span: Span| {
            if is_deref_place(&e.0) {
                Ok(e)
            } else {
                Err(PErr::expected_input_found(span, None, None))
            }
        });
    let deref_postfix_inc = paren_deref
        .clone()
        .then(inc_op.clone())
        .map(|(target, increment)| Expr::DerefIncDec {
            target: Box::new(target),
            increment,
            prefix: false,
        });
    let deref_prefix_inc = inc_op
        .clone()
        .then(paren_deref)
        .map(|(increment, target)| Expr::DerefIncDec {
            target: Box::new(target),
            increment,
            prefix: true,
        });

    // `[1, 2, 3]`, `[0; 100]`, `[0; 2, 3]`, `[]`
    let array_lit = expr
        .clone()
        .then(
            just(Token::Semi)
                .ignore_then(expr.clone().separated_by(just(Token::Comma)).at_least(1))
                .map(Ok)
                .or(just(Token::Comma)
                    .ignore_then(expr.clone())
                    .repeated()
                    .then_ignore(just(Token::Comma).or_not())
                    .map(Err)),
        )
        .or_not()
        .delimited_by(open_bracket(), just(Token::RBracket))
        .map(|content| match content {
            None => Expr::Array(Vec::new()),
            Some((value, Ok(counts))) => Expr::ArrayRepeat {
                value: Box::new(value),
                counts,
            },
            Some((first, Err(rest))) => {
                let mut items = vec![first];
                items.extend(rest);
                Expr::Array(items)
            }
        });
    let dollar = just(Token::Dollar).to(Expr::Dollar);
    // `.x`, `.heal(5)` inside `using (p := ...) { }`: the `.` is left for the member.
    let using_dot = just(Token::Dot).rewind().to(Expr::Var(crate::ast::USING_DOT.to_string()));

    let atom = choice((
        deref_prefix_inc,
        deref_postfix_inc,
        prefix_inc,
        postfix_inc,
        array_lit,
        dollar,
        literal,
        match_expr,
        lambda,
        variant_lit,
        generic_ref,
        struct_lit,
        var,
        old_move,
        using_dot,
    ))
        .map_with_span(|e, span: Span| {
            if matches!(&e, Expr::Var(n) if n == crate::ast::USING_DOT) {
                let at = span.start;
                return (e, at..at + 1);
            }
            if let Expr::AddrOf { mutable: false, raw: false, inner } = &e {
                if let Expr::Bytes(_) = &inner.0 {
                    // (the checker keeps facts by span, so the array needs its own)
                    let array = Box::new((inner.0.clone(), span.start..span.end - 1));
                    return (Expr::AddrOf { mutable: false, raw: false, inner: array }, span);
                }
            }
            if let Expr::Cast { ty, inner } = e {
                if ty.1 == (0..0) {
                    let inner = Box::new((inner.0, span.clone()));
                    return (Expr::Cast { ty: (ty.0, span.clone()), inner }, span);
                }
                return (Expr::Cast { ty, inner }, span);
            }
            (e, span)
        })
        // `(x)` groups, `(a, b)` is a tuple.
        .or(expr
            .clone()
            .separated_by(just(Token::Comma))
            .at_least(1)
            .then(just(Token::Comma).or_not())
            .delimited_by(just(Token::LParen), just(Token::RParen))
            .map_with_span(|(mut items, trailing), span: Span| {
                if items.len() == 1 && trailing.is_none() {
                    items.pop().unwrap()
                } else {
                    (Expr::Tuple(items), span)
                }
            }))
        .boxed();

    // Calls: `f(1)`, `make(true)(5)`; an argument may be a range (`s.get(1..3)`).
    // `args...` – the values of a pack (`Args... args`) given on to another variadic function.
    let spread = just(Token::Mut)
        .or_not()
        .then(ident())
        .then_ignore(just(Token::Ellipsis))
        .map_with_span(|(m, (n, _)), span: Span| match m {
            // `mut args...`: the values lent on for changing.
            Some(_) => (Expr::MutOf(Box::new((Expr::Spread(n), span.clone()))), span),
            None => (Expr::Spread(n), span),
        });
    let args = spread
        .or(expr.clone())
        .separated_by(just(Token::Comma))
        .allow_trailing()
        .delimited_by(just(Token::LParen), just(Token::RParen))
        .map_with_span(|args, span: Span| (args, span));
    // `.name`, `.name(args)` (and the old `->`)
    // `copy` is a keyword (`copy struct`) and also the built-in method `x.copy()`.
    let member_name = ident().or(just(Token::Copy).map_with_span(|_, span| ("copy".to_string(), span)));
    // `.next<ToHost>(args)`: the type arguments of a method. Like for functions, only names
    // that some `fn name<...>` declares take them, so `f(a.x < b, c > (d))` stays two
    // comparisons. `a.x < b > (c)` could compare only a `bool`, so it is always read as a call.
    let typed_call = member_name
        .clone()
        .then(type_args())
        .then(args.clone())
        .try_map(move |((name, targs), call), span: Span| {
            if targs.len() == 1 || methods.contains(&name.0) {
                Ok((name, targs, Some(call)))
            } else {
                Err(PErr::expected_input_found(span, None, None))
            }
        });
    let named_call = typed_call.or(member_name.then(args.clone().or_not()).map(|(name, call)| (name, Vec::new(), call)));
    let member = just(Token::Dot)
        .to(false)
        .or(just(Token::Arrow).to(true))
        .then(named_call.clone())
        .map(|(arrow, (name, targs, call))| Suffix::Member(name, arrow, targs, call));
    let index = just(Token::Dot).ignore_then(tuple_index()).map(Suffix::TupleIndex);
    // `::name`, `::name(args)`
    let type_member = just(Token::ColonColon)
        .ignore_then(named_call.clone())
        .map(|(name, targs, call)| Suffix::Path(name, targs, call));
    // `[i]`, `[lo..hi]`, `[lo..<hi]`
    let range_op = just(Token::DotDot).to(true).or(just(Token::DotDotLt).to(false));
    let bracket = expr
        .clone()
        .then(range_op.then(expr.clone()).or_not())
        .delimited_by(open_bracket(), just(Token::RBracket))
        .map_with_span(|(i, range), span: Span| Suffix::Bracket(i, range, span));
    // `(Human as Pilot)::make()`, `(Jan as Doctor)::SALARY`: things of the trait `Pilot` that
    // the type has. (a value in front of `as` is an expression, see `wrong_as`)
    let of_trait = type_expr()
        .then_ignore(just(Token::As))
        .then(type_expr())
        .delimited_by(just(Token::LParenAs), just(Token::RParen))
        .then_ignore(just(Token::ColonColon))
        .then(named_call)
        .try_map(|((of, tr), (name, fn_targs, call)), span: Span| {
            let Some((tr, args)) = chosen_trait(tr) else {
                return Err(PErr::custom(span, "behind `as` stands the name of a trait: `(Type as Trait)::NAME`"));
            };
            let at = span.start..name.1.end;
            let end = call.as_ref().map_or(name.1.end, |c| c.1.end);
            let name = (format!("{}{}", name.0, crate::ast::OF_TRAIT), name.1);
            let path = (Expr::Path { ty: tr, targs: std::iter::once(of).chain(args).collect(), name, fn_targs }, at);
            Ok(match call {
                None => path,
                Some((a, _)) => (Expr::Call(Box::new(path), a), span.start..end),
            })
        });
    let suffix = args
        .map(|(a, span)| Suffix::Call(a, span))
        .or(index)
        .or(bracket)
        .or(type_member)
        .or(member);

    let enums_post = enums.clone();
    let structs_post = structs.clone();
    let postfix = of_trait
        .or(atom)
        .then(suffix.repeated())
        .foldl(move |base: Spanned<Expr>, suffix: Suffix| {
            // `(h as Pilot).fly()`: the method of this trait.
            let base = match base {
                (Expr::Legacy { msg, help, inner }, at) if msg == AS_MSG => {
                    let (Expr::PtrCast { ty, inner: value }, ispan) = *inner else { unreachable!("made by `wrong_as`") };
                    // (the parentheses are not in the place)
                    let start = ispan.start.saturating_sub(1);
                    match (&suffix, chosen_trait(ty.clone())) {
                        (Suffix::Member(name, false, targs, Some((args, end))), Some((name_of, of_args))) => {
                            let of = Some(Box::new(crate::ast::Chosen { name: name_of, args: of_args }));
                            return (Expr::MethodCall { recv: value, method: name.clone(), targs: targs.clone(), args: args.clone(), path: false, of }, start..end.end);
                        }
                        (Suffix::Member(name, false, ..), Some(_)) => {
                            let help = format!("a trait has methods, no fields; a method is called: `.{}(...)`", name.0);
                            return (legacy("only a method can be chosen with `as`", help, *value), at);
                        }
                        _ => (Expr::Legacy { msg, help, inner: Box::new((Expr::PtrCast { ty, inner: value }, ispan)) }, at),
                    }
                }
                other => other,
            };
            let start = base.1.start;
            // `Some(x)` – a value of the built-in `Option`.
            if let (Expr::Var(n), Suffix::Call(a, span)) = (&base.0, &suffix) {
                if n == "Some" {
                    return (
                        Expr::Variant {
                            ty: ("Option".to_string(), base.1.clone()),
                            targs: Vec::new(),
                            variant: (n.clone(), base.1.clone()),
                            fn_targs: Vec::new(),
                            args: VariantArgs::Tuple(a.clone(), span.clone()),
                        },
                        start..span.end,
                    );
                }
            }
            // `Option<i32>::Some(3)` – the values of a variant written with its type arguments.
            if let (Expr::Variant { args: VariantArgs::None, targs, .. }, Suffix::Call(a, span)) = (&base.0, &suffix) {
                if !targs.is_empty() {
                    let mut e = base.0.clone();
                    if let Expr::Variant { args, .. } = &mut e {
                        *args = VariantArgs::Tuple(a.clone(), span.clone());
                    }
                    return (e, start..span.end);
                }
            }
            // `Color::Red`, `Shape::Circle(2.5)`, `Status::from(n)`, `Point::origin()`,
            // `i32::parse(s)` – things of a type, not of a value. The old forms with `.`
            // (`Color.Red`, `Point.origin()`) are parsed only to explain them.
            let of_type = match (&base.0, &suffix) {
                (Expr::Var(n), Suffix::Path(name, fn_targs, call)) => Some((n.clone(), name.clone(), fn_targs.clone(), call.clone(), false)),
                (Expr::Var(n), Suffix::Member(name, false, fn_targs, call))
                    if enums_post.contains(n) || structs_post.contains(n) || crate::types::Type::from_name(n).is_some() =>
                {
                    Some((n.clone(), name.clone(), fn_targs.clone(), call.clone(), true))
                }
                _ => None,
            };
            if let Some((n, name, fn_targs, call, old)) = of_type {
                let end = call.as_ref().map(|c| c.1.end).unwrap_or(name.1.end);
                let ty = (n.clone(), base.1.clone());
                let e = if enums_post.contains(&n) {
                    Expr::Variant {
                        ty,
                        targs: Vec::new(),
                        variant: name.clone(),
                        fn_targs,
                        args: match &call {
                            None => VariantArgs::None,
                            Some((a, span)) => VariantArgs::Tuple(a.clone(), span.clone()),
                        },
                    }
                } else if structs_post.contains(&n) {
                    let path = (Expr::Path { ty, targs: Vec::new(), name: name.clone(), fn_targs }, start..name.1.end);
                    match &call {
                        None => path.0,
                        Some((a, _)) => Expr::Call(Box::new(path), a.clone()),
                    }
                } else {
                    // A built-in type (`i32::parse`), a type parameter (`E::count()`),
                    // or a name that is no type – the checker explains that.
                    match &call {
                        None => Expr::Path { ty, targs: Vec::new(), name: name.clone(), fn_targs: Vec::new() },
                        Some((a, _)) => Expr::MethodCall { recv: Box::new(base.clone()), method: name.clone(), targs: fn_targs, args: a.clone(), path: true, of: None },
                    }
                };
                if old {
                    let help = format!("write `{n}::{}{}`", name.0, if call.is_some() { "(...)" } else { "" });
                    return (legacy(TYPE_DOT_MSG, help, (e, start..end)), start..end);
                }
                return (e, start..end);
            }
            // `S::Error::custom("...")`: a function of an associated type of a type parameter.
            if let (Suffix::Path(name, fn_targs, Some((a, end))), Expr::Path { ty, targs, name: of, .. }) = (&suffix, &base.0) {
                if targs.is_empty() {
                    let recv = (Expr::Var(format!("{}::{}", ty.0, of.0)), base.1.clone());
                    return (Expr::MethodCall { recv: Box::new(recv), method: name.clone(), targs: fn_targs.clone(), args: a.clone(), path: true, of: None }, start..end.end);
                }
            }
            // `S::Error::CODE`: a constant of an associated type of a type parameter.
            if let (Suffix::Path(name, _, None), Expr::Path { ty, targs, name: of, .. }) = (&suffix, &base.0) {
                if targs.is_empty() && !structs_post.contains(&ty.0) && !enums_post.contains(&ty.0) {
                    let ty = (format!("{}::{}", ty.0, of.0), base.1.clone());
                    return (Expr::Path { ty, targs: Vec::new(), name: name.clone(), fn_targs: Vec::new() }, start..name.1.end);
                }
            }
            // `p.pos::x` – `::` only follows the name of a type or a module.
            if let Suffix::Path(name, fn_targs, call) = &suffix {
                let end = call.as_ref().map(|c| c.1.end).unwrap_or(name.1.end);
                let help = format!("for a value write `.{}`", name.0);
                let e = match call {
                    None => Expr::Field { base: Box::new(base), field: name.clone() },
                    Some((a, _)) => Expr::MethodCall { recv: Box::new(base), method: name.clone(), targs: fn_targs.clone(), args: a.clone(), path: false, of: None },
                };
                return (legacy("`::` goes only after the name of a type or a module", help, (e, start..end)), start..end);
            }
            let (e, span) = match suffix {
                // `a[1..3]`, `a[2..]`, `a[..<n]`, `a[..]`: a slice (or a type's `Index` of a range).
                Suffix::Bracket(index, None, span) if range_parts(&index).is_some() => {
                    let (lo, hi, inclusive, _) = range_parts(&index).unwrap();
                    return (
                        Expr::Slice {
                            base: Box::new(base),
                            lo: Box::new(lo),
                            hi: Box::new(hi),
                            inclusive,
                            mutable: false,
                        },
                        start..span.end,
                    );
                }
                Suffix::Bracket(index, None, span) => {
                    return (
                        Expr::Index {
                            base: Box::new(base),
                            index: Box::new(index),
                        },
                        start..span.end,
                    )
                }
                Suffix::Bracket(lo, Some((inclusive, hi)), span) => {
                    return (
                        Expr::Slice {
                            base: Box::new(base),
                            lo: Box::new(lo),
                            hi: Box::new(hi),
                            inclusive,
                            mutable: false,
                        },
                        start..span.end,
                    )
                }
                Suffix::TupleIndex(parts) => {
                    return parts.into_iter().fold(base, |base, field| {
                        let span = start..field.1.end;
                        (
                            Expr::Field {
                                base: Box::new(base),
                                field,
                            },
                            span,
                        )
                    })
                }
                Suffix::Call(args, span) => {
                    return (Expr::Call(Box::new(base), args), start..span.end)
                }
                Suffix::Path(..) => unreachable!("handled above"),
                Suffix::Member(name, arrow, _, None) => {
                    let end = name.1.end;
                    let help = format!("write `.{}`", name.0);
                    let e = (
                        Expr::Field {
                            base: Box::new(base),
                            field: name,
                        },
                        start..end,
                    );
                    if !arrow {
                        return e;
                    }
                    (legacy("Flint has no `->` any more", help, e), start..end)
                }
                Suffix::Member(name, arrow, targs, Some((args, span))) => {
                    let help = format!("write `.{}(...)`", name.0);
                    let e = (
                        Expr::MethodCall {
                            recv: Box::new(base),
                            method: name,
                            targs,
                            args,
                            path: false,
                            of: None,
                        },
                        start..span.end,
                    );
                    if !arrow {
                        return e;
                    }
                    (legacy("Flint has no `->` any more", help, e), start..span.end)
                }
            };
            (e, span)
        })
        .boxed();

    // `-x`, `!x`, `own x`; `*x` is the old dereference, parsed only to explain it.
    #[derive(Clone)]
    enum Prefix {
        Op(UnOp),
        Own,
        Mut,
        Try,
        Star,
        /// `&` (`mut`, `raw`)
        Addr(bool, bool),
        Cast(Spanned<String>),
        PtrCast(Spanned<TypeExpr>),
    }
    // `(f32)` – a cast. Built-in type names cannot name variables, so
    // `(i32)` in front of a value is always a cast, never a value in parentheses.
    // `(Status)n` – a cast to an enum (its name is known from the declarations).
    let enums_cast = enums.clone();
    let enums_as = enums.clone();
    let cast = select! { Token::Ident(name) => name.clone() }
        .try_map(move |name, span: Span| {
            if crate::types::Type::from_name(&name).is_some() || enums_cast.contains(&name) {
                Ok((name, span))
            } else {
                Err(PErr::expected_input_found(span, None, None))
            }
        })
        .delimited_by(just(Token::LParen), just(Token::RParen))
        .map(Prefix::Cast);
    // `(*mut u32)0x40021000` – a pointer cast (`(*mut` can never start an expression).
    let ptr_cast = type_expr()
        .delimited_by(just(Token::LParen), just(Token::RParen))
        .try_map(|t: Spanned<TypeExpr>, span: Span| match t.0 {
            // (`(&x)` is the borrow of `x` in parentheses, not a cast.)
            TypeExpr::Ptr { amp: false, .. } => Ok(t),
            _ => Err(PErr::expected_input_found(span, None, None)),
        })
        .map(Prefix::PtrCast);
    let unary_op = choice((
        cast,
        ptr_cast,
        // `&raw const x`, `&raw mut x`; `raw` is an ordinary name elsewhere (`&raw`).
        just(Token::Amp)
            .ignore_then(select! { Token::Ident(name) if name == "raw" => () })
            .ignore_then(just(Token::Const).to(false).or(just(Token::Mut).to(true)))
            .map(|m| Prefix::Addr(m, true)),
        just(Token::Amp)
            .ignore_then(just(Token::Mut).or_not())
            .map(|m| Prefix::Addr(m.is_some(), false)),
        just(Token::Minus).to(Prefix::Op(UnOp::Neg)),
        just(Token::Bang).to(Prefix::Op(UnOp::Not)),
        just(Token::Tilde).to(Prefix::Op(UnOp::Tilde)),
        just(Token::Own).to(Prefix::Own),
        just(Token::Mut).to(Prefix::Mut),
        just(Token::Try).to(Prefix::Try),
        just(Token::Star).to(Prefix::Star),
    ))
    .map_with_span(|op, span| (op, span));
    let unary = unary_op
        .repeated()
        .then(postfix)
        .foldr(|(op, op_span): (Prefix, Span), rhs: Spanned<Expr>| {
            let span = op_span.start..rhs.1.end;
            match op {
                Prefix::Op(op) => (Expr::Unary(op, Box::new(rhs)), span),
                Prefix::Cast(ty) => (
                    Expr::Cast {
                        ty,
                        inner: Box::new(rhs),
                    },
                    span,
                ),
                // `own T fn(...) => ...` is a lambda returning a new value.
                Prefix::Own | Prefix::Mut if lambda_takes_mark(&rhs) => {
                    let mut rhs = rhs;
                    if let Expr::Lambda(f) = &mut rhs.0 {
                        let m = if matches!(op, Prefix::Own) { Mode::Own } else { Mode::Mut };
                        set_mark(&mut f.ret.0, m);
                        f.ret.1 = op_span.start..f.ret.1.end;
                    }
                    (rhs.0, span)
                }
                Prefix::Own => (Expr::Own(Box::new(rhs)), span),
                Prefix::Try => (Expr::Try(Box::new(rhs)), span),
                // `mut p.pos` lends a place; `mut pick(...)` keeps a returned borrow.
                Prefix::Mut => match expr_to_place(&rhs) {
                    Some(place) => (Expr::MutRef(place), span),
                    None => match rhs.0 {
                        // `mut a[1..3]` – a slice for changing.
                        Expr::Slice {
                            base,
                            lo,
                            hi,
                            inclusive,
                            mutable: false,
                        } => (
                            Expr::Slice {
                                base,
                                lo,
                                hi,
                                inclusive,
                                mutable: true,
                            },
                            span,
                        ),
                        other => (Expr::MutOf(Box::new((other, rhs.1))), span),
                    },
                },
                Prefix::Star => (Expr::Deref(Box::new(rhs)), span),
                Prefix::Addr(mutable, raw) => (
                    Expr::AddrOf {
                        mutable,
                        raw,
                        inner: Box::new(rhs),
                    },
                    span,
                ),
                Prefix::PtrCast(ty) => (
                    Expr::PtrCast {
                        ty,
                        inner: Box::new(rhs),
                    },
                    span,
                ),
            }
        })
        // `x as i32`, `h as Pilot`
        .then(just(Token::As).ignore_then(type_expr()).repeated())
        .foldl(move |value, ty| wrong_as(value, ty, &enums_as))
        .boxed();

    let product = unary
        .clone()
        .then(
            choice((
                just(Token::Star).to(BinOp::Mul),
                just(Token::Slash).to(BinOp::Div),
                just(Token::Percent).to(BinOp::Rem),
            ))
            .then(unary)
            .repeated(),
        )
        .foldl(bin)
        .boxed();

    let sum = product
        .clone()
        .then(
            choice((
                just(Token::Plus).to(BinOp::Add),
                just(Token::Minus).to(BinOp::Sub),
            ))
            .then(product)
            .repeated(),
        )
        .foldl(bin)
        .boxed();

    // `<<` / `>>` are two `<` / `>` written together (so `List<List<i32>>` still closes twice).
    let two = |t: Token| {
        just(t.clone())
            .map_with_span(|_, s: Span| s)
            .then(just(t).map_with_span(|_, s: Span| s))
            .try_map(|(a, b), span| if a.end == b.start { Ok(()) } else { Err(PErr::expected_input_found(span, None, None)) })
    };
    let shift = sum
        .clone()
        .then(choice((two(Token::Lt).to(BinOp::Shl), two(Token::Gt).to(BinOp::Shr))).then(sum).repeated())
        .foldl(bin)
        .boxed();
    // Like Rust (not C): bit operators bind tighter than comparisons, so `x & 1 == 0` is `(x & 1) == 0`.
    let bit_and = shift
        .clone()
        .then(just(Token::Amp).to(BinOp::BitAnd).then(shift).repeated())
        .foldl(bin)
        .boxed();
    let bit_xor = bit_and
        .clone()
        .then(just(Token::Caret).to(BinOp::BitXor).then(bit_and).repeated())
        .foldl(bin)
        .boxed();
    let bit_or = bit_xor
        .clone()
        .then(just(Token::Pipe).to(BinOp::BitOr).then(bit_xor).repeated())
        .foldl(bin)
        .boxed();

    let compare = bit_or
        .clone()
        .then(
            choice((
                just(Token::Le).to(BinOp::Le),
                just(Token::Ge).to(BinOp::Ge),
                just(Token::Lt).to(BinOp::Lt),
                just(Token::Gt).to(BinOp::Gt),
            ))
            .then(bit_or)
            .repeated(),
        )
        .foldl(bin)
        .boxed();

    let equality = compare
        .clone()
        .then(
            choice((
                just(Token::EqEq).to(BinOp::Eq),
                just(Token::NotEq).to(BinOp::Ne),
            ))
            .then(compare)
            .repeated(),
        )
        .foldl(bin)
        .boxed();

    let and = equality
        .clone()
        .then(just(Token::AndAnd).to(BinOp::And).then(equality).repeated())
        .foldl(bin)
        .boxed();

    let or = and
        .clone()
        .then(just(Token::OrOr).to(BinOp::Or).then(and).repeated())
        .foldl(bin)
        .boxed();

    // Ranges (like Rust's, lower than `||`): `a..b` (with `b`), `a..<b`, `a..`,
    // `..b`, `..<b`, `..` – structs of std::core (`RangeInclusive { start = a, end = b }`).
    let range_op = just(Token::DotDot).to(true).or(just(Token::DotDotLt).to(false));
    let prefix_range = range_op
        .clone()
        .map_with_span(|inclusive, span: Span| (inclusive, span))
        .then(or.clone().or_not())
        .map(|((inclusive, op), hi)| match hi {
            None if inclusive => range_lit("RangeFull", None, None, op),
            None => range_lit("RangeTo", None, None, op),
            Some(hi) => {
                let at = op.start..hi.1.end;
                range_lit(if inclusive { "RangeToInclusive" } else { "RangeTo" }, None, Some(hi), at)
            }
        });
    let or_hi = or.clone();
    let or = prefix_range
        .or(or
            .then(range_op.map_with_span(|inclusive, span: Span| (inclusive, span)).then(or_hi.or_not()).or_not())
            .map(|(lo, range)| match range {
                None => lo,
                Some(((inclusive, op), hi)) => match hi {
                    None => {
                        let at = lo.1.start..op.end;
                        range_lit("RangeFrom", Some(lo), None, at)
                    }
                    Some(hi) => {
                        let at = lo.1.start..hi.1.end;
                        range_lit(if inclusive { "RangeInclusive" } else { "Range" }, Some(lo), Some(hi), at)
                    }
                },
            }))
        .boxed();

    // `cond ? a : b` – lowest precedence, right-associative
    or.then(
        just(Token::Question)
            .ignore_then(expr.clone())
            .then_ignore(just(Token::Colon))
            .then(tail)
            .or_not(),
    )
    .map(|(cond, rest)| match rest {
        None => cond,
        Some((a, b)) => {
            let span = cond.1.start..b.1.end;
            (Expr::Ternary(Box::new(cond), Box::new(a), Box::new(b)), span)
        }
    })
    .boxed()
}

/// A range literal: `RangeInclusive { start = a, end = b }` of std::core. Its name
/// has an empty span (`range_parts` knows it by that).
fn range_lit(kind: &str, lo: Option<Spanned<Expr>>, hi: Option<Spanned<Expr>>, at: Span) -> Spanned<Expr> {
    let mut fields = Vec::new();
    if let Some(lo) = lo {
        fields.push((("start".to_string(), at.start..at.start), lo));
    }
    if let Some(hi) = hi {
        fields.push((("end".to_string(), at.end..at.end), hi));
    }
    (Expr::StructLit { name: (format!("std::core::{kind}"), at.start..at.start), targs: Vec::new(), fields }, at)
}

/// The parts of a range literal written with `..` (`a..b`, `a..`, `..<b`, `..`):
/// start, end, whether the end is included, and whether it has a start and an
/// end written. `$` stands for a missing end, `0` for a missing start.
pub(crate) fn range_parts(e: &Spanned<Expr>) -> Option<(Spanned<Expr>, Spanned<Expr>, bool, bool)> {
    let Expr::StructLit { name, targs, fields } = &e.0 else { return None };
    if !targs.is_empty() || name.1 != (e.1.start..e.1.start) {
        return None;
    }
    let kind = name.0.strip_prefix("std::core::")?;
    let field = |n: &str| fields.iter().find(|f| f.0 .0 == n).map(|f| f.1.clone());
    let zero = (Expr::Int("0".to_string()), e.1.start..e.1.start);
    let dollar = (Expr::Dollar, e.1.end..e.1.end);
    Some(match kind {
        "Range" => (field("start")?, field("end")?, false, true),
        "RangeInclusive" => (field("start")?, field("end")?, true, true),
        "RangeFrom" => (field("start")?, dollar, true, false),
        "RangeTo" => (zero, field("end")?, false, false),
        "RangeToInclusive" => (zero, field("end")?, true, false),
        "RangeFull" => (zero, dollar, true, false),
        _ => return None,
    })
}

/// `+=`, `<<=`...: the operator before the `=`.
fn compound_op() -> impl Parser<Token, BinOp, Error = PErr> + Clone {
    choice((
        just(Token::PlusEq).to(BinOp::Add),
        just(Token::MinusEq).to(BinOp::Sub),
        just(Token::StarEq).to(BinOp::Mul),
        just(Token::SlashEq).to(BinOp::Div),
        just(Token::PercentEq).to(BinOp::Rem),
        just(Token::AmpEq).to(BinOp::BitAnd),
        just(Token::PipeEq).to(BinOp::BitOr),
        just(Token::CaretEq).to(BinOp::BitXor),
        // `<<=` / `>>=`: `<` + `<=` / `>` + `>=` written together.
        just(Token::Lt)
            .map_with_span(|_, s: Span| s)
            .then(just(Token::Le).map_with_span(|_, s: Span| s))
            .try_map(|(a, b), span| if a.end == b.start { Ok(BinOp::Shl) } else { Err(PErr::expected_input_found(span, None, None)) }),
        just(Token::Gt)
            .map_with_span(|_, s: Span| s)
            .then(just(Token::Ge).map_with_span(|_, s: Span| s))
            .try_map(|(a, b), span| if a.end == b.start { Ok(BinOp::Shr) } else { Err(PErr::expected_input_found(span, None, None)) }),
    ))
}

/// `match (value) { Ok(n) => { ... } Err(e) => { ... } }`, and for enums
/// `Shape::Circle(r) => { ... }`, `Shape::Rect { w, h } => { ... }`, `Sat | Sun => { ... }`,
/// `_ => { ... }`. After an arm without a block (`Sat => "free",`) a `,` follows, except
/// after the last one; after a block it may be left out (like Rust).
fn match_parts<E, B>(expr: E, raw_block: B) -> impl Parser<Token, (Spanned<Expr>, Vec<MatchArm>), Error = PErr> + Clone
where
    E: Parser<Token, Spanned<Expr>, Error = PErr> + Clone + 'static,
    B: Parser<Token, Block, Error = PErr> + Clone + 'static,
{
    let binds = ident()
        .separated_by(just(Token::Comma))
        .allow_trailing()
        .delimited_by(just(Token::LParen), just(Token::RParen))
        .map(PatBinds::Tuple)
        .or(ident()
            .separated_by(just(Token::Comma))
            .allow_trailing()
            .delimited_by(just(Token::LBrace), just(Token::RBrace))
            .map(PatBinds::Named))
        .or_not()
        .map(|b| b.unwrap_or(PatBinds::None));
    // `Shape::Circle(r) =>`; the old `Shape.Circle(r) =>` is explained.
    let pattern = ident()
        .then(
            just(Token::ColonColon)
                .to(false)
                .or(just(Token::Dot).to(true))
                .then(ident())
                .validate(|(old, v): (bool, Spanned<String>), span: Span, emit| {
                    if old {
                        emit(PErr::custom(span, format!("{TYPE_DOT_MSG}; write `::{}` in the pattern", v.0)));
                    }
                    v
                })
                .or_not(),
        )
        .then(binds)
        .map(|((first, second), bindings)| {
            let (enum_name, name) = match second {
                Some(v) => (Some(first), v),
                None => (None, first),
            };
            Pattern { enum_name, name, bindings }
        });
    let patterns = just(Token::Pipe).or_not().ignore_then(pattern.separated_by(just(Token::Pipe)).at_least(1));
    let comma = just(Token::Comma).ignored().or(just(Token::RBrace).rewind().ignored());
    let jump = choice((
        just(Token::Return).ignore_then(expr.clone().or_not()).map(Stmt::Return),
        just(Token::Break).to(Stmt::Break),
        just(Token::Continue).to(Stmt::Continue),
    ));
    // `Up => y -= 1,`: the target is read as an expression first, so that a value is
    // not read twice.
    let set = just(Token::Eq).to(None).or(compound_op().map(Some)).then(expr.clone());
    let value = expr.clone().then(set.or_not()).try_map(|(e, set), _: Span| {
        let Some((op, value)) = set else { return Ok(Stmt::Value(e)) };
        let place = expr_to_place(&e);
        if place.is_none() && !is_deref_place(&e.0) {
            return Err(PErr::custom(e.1, "this cannot be changed: only a variable or a part of it can stand before `=`"));
        }
        let value = match op {
            Some(op) => {
                let span = e.1.start..value.1.end;
                (Expr::Binary(Box::new(e.clone()), op, Box::new(value)), span)
            }
            None => value,
        };
        Ok(match place {
            Some(target) => Stmt::Assign { target, value },
            None => Stmt::DerefAssign { target: e, value },
        })
    });
    let short = jump.or(value).map_with_span(|s, span: Span| vec![(s, span)]).then_ignore(comma);
    let body = raw_block.then_ignore(just(Token::Comma).or_not()).map(|b| (b, false)).or(short.map(|b| (b, true)));
    let arm = patterns.then_ignore(just(Token::FatArrow)).then(body).map(|(pats, (body, short))| MatchArm { pats, body, short });
    just(Token::Match)
        .ignore_then(expr.delimited_by(just(Token::LParen), just(Token::RParen)).labelled("value in `( )`"))
        .then(arm.repeated().delimited_by(just(Token::LBrace), just(Token::RBrace)))
}

/// Whether a block gives a value: its last line is one without `;`, or a `match` with such
/// an arm.
fn gives_value(b: &Block) -> bool {
    match b.last() {
        Some((Stmt::Value(_), _)) => true,
        Some((Stmt::Match { arms, .. }, _)) => arms.iter().any(|a| gives_value(&a.body)),
        _ => false,
    }
}

/// Decides what `x` without `;` at the end of a block means: the value of the block
/// (`value`: an arm of a `match` with a value, like in Rust), or a forgotten `;`.
fn settle(b: &mut Block, value: bool, emit: &mut dyn FnMut(PErr)) {
    let last = b.len().saturating_sub(1);
    for (i, (s, span)) in b.iter_mut().enumerate() {
        let value = value && i == last;
        match s {
            Stmt::Match { arms, .. } => {
                let value = value && arms.iter().any(|a| gives_value(&a.body));
                arms.iter_mut().for_each(|a| settle_arm(a, value, emit));
                if value {
                    let Stmt::Match { value, arms } = std::mem::replace(s, Stmt::Break) else { unreachable!() };
                    *s = Stmt::Value((Expr::Match { value: Box::new(value), arms }, span.clone()));
                }
            }
            Stmt::Value(_) if !value => {
                emit(missing_semi(span.end));
                let Stmt::Value(e) = std::mem::replace(s, Stmt::Break) else { unreachable!() };
                *s = Stmt::Expr(e);
            }
            _ => {}
        }
    }
}

fn settle_arm(a: &mut MatchArm, value: bool, emit: &mut dyn FnMut(PErr)) {
    if !a.short {
        settle(&mut a.body, value, emit);
    } else if let (false, Some((s @ Stmt::Value(_), _))) = (value, a.body.last_mut()) {
        // `Sat => work(),` of a `match` without a value: `Sat => { work(); }`.
        let Stmt::Value(e) = std::mem::replace(s, Stmt::Break) else { unreachable!() };
        *s = Stmt::Expr(e);
    }
}

fn missing_semi(at: usize) -> PErr {
    PErr::custom(at..at, "missing `;` – every statement ends with `;`, also the last one before `}`")
}

fn stmt_parser<S, E, B, R, F>(stmt: S, expr: E, block: B, raw_block: R, inner_fn: F) -> impl Parser<Token, Spanned<Stmt>, Error = PErr> + Clone
where
    S: Parser<Token, Spanned<Stmt>, Error = PErr> + Clone + 'static,
    E: Parser<Token, Spanned<Expr>, Error = PErr> + Clone + 'static,
    B: Parser<Token, Block, Error = PErr> + Clone + 'static,
    R: Parser<Token, Block, Error = PErr> + Clone + 'static,
    F: Parser<Token, Func, Error = PErr> + Clone + 'static,
{
    let condition = expr
        .clone()
        .delimited_by(just(Token::LParen), just(Token::RParen))
        .labelled("condition in `( )`");

    // `else if (...)` is parsed as an else block containing the nested `if`.
    let else_branch = just(Token::Else).ignore_then(
        block.clone().or(just(Token::If)
            .rewind()
            .ignore_then(stmt)
            .map(|s| vec![s])),
    );

    let if_stmt = just(Token::If)
        .ignore_then(condition.clone())
        .then(block.clone())
        .then(else_branch.clone().or_not())
        .map(|((cond, then_block), else_block)| Stmt::If {
            cond,
            then_block,
            else_block,
        });

    // `if const (T : Debug) { ... }`: known when compiling, for each type `T`.
    let has_trait = bound_param()
        .then_ignore(just(Token::Colon))
        .then(bounds())
        .delimited_by(just(Token::LParen), just(Token::RParen))
        .map_with_span(|(param, items), span: Span| (Expr::HasTrait(Box::new(where_clause(param, items))), span));
    let if_const = just(Token::If)
        .ignore_then(just(Token::Const))
        .ignore_then(has_trait)
        .then(block.clone())
        .then(else_branch.or_not())
        .map(|((cond, then_block), else_block)| Stmt::If { cond, then_block, else_block });
    let if_stmt = if_const.or(if_stmt);

    let while_stmt = just(Token::While)
        .ignore_then(condition.clone())
        .then(block.clone())
        .map(|(cond, body)| Stmt::While { cond, body });

    // `do { ... } while (cond);`
    let do_while = just(Token::Do)
        .ignore_then(block.clone())
        .then_ignore(just(Token::While))
        .then(condition)
        .then_ignore(end_semi())
        .map(|(body, cond)| Stmt::DoWhile { body, cond });

    let break_stmt = just(Token::Break).then_ignore(end_semi()).to(Stmt::Break);
    let continue_stmt = just(Token::Continue).then_ignore(end_semi()).to(Stmt::Continue);

    let return_stmt = just(Token::Return)
        .ignore_then(expr.clone().or_not())
        .then_ignore(end_semi())
        .map(Stmt::Return);

    let mut_flag = just(Token::Mut).or_not().map(|m| m.is_some());
    // `mut` in front of a typed variable.
    let mut_kw = mut_word()
        .map_with_span(|_, span: Span| (Mode::Mut, span))
        .or_not();

    // The statements below are written without their `;` so that the header of
    // `for (...)` can use them too.

    // `[mut] type name = value`  (`type name := value` is parsed too, so the
    // checker can report a clear error)
    let typed_let = mut_kw
        .clone()
        .then(type_expr())
        .map(|(m, mut ty)| {
            let m = old_ptr_slot(m, &mut ty);
            (m.is_some(), ty)
        })
        .then(ident())
        .then(
            just(Token::Eq)
                .to(false)
                .or(just(Token::ColonEq).to(true))
                .map_with_span(|colon, span| (colon, span)),
        )
        .then(expr.clone())
        .map(|((((mutable, ty), name), (colon, colon_span)), value)| Stmt::Let {
            mutable,
            ty: Some(ty),
            name,
            value,
            colon_eq_with_type: if colon { Some(colon_span) } else { None },
        });

    // `[mut] name := value`
    let infer_let = mut_flag
        .then(ident())
        .then_ignore(just(Token::ColonEq))
        .then(expr.clone())
        .map(|((mutable, name), value)| Stmt::Let {
            mutable,
            ty: None,
            name,
            value,
            colon_eq_with_type: None,
        });

    // `q, r := value;`, `mut a, _ := value;`
    let tuple_name = just(Token::Mut).or_not().map(|m| m.is_some()).then(ident());
    let let_tuple = tuple_name
        .clone()
        .then(just(Token::Comma).ignore_then(tuple_name).repeated().at_least(1))
        .then_ignore(just(Token::ColonEq))
        .then(expr.clone())
        .then_ignore(just(Token::Semi))
        .map(|((first, rest), value)| {
            let mut names = vec![first];
            names.extend(rest);
            Stmt::LetTuple { names, value }
        });

    let match_stmt = match_parts(expr.clone(), raw_block).map(|(value, arms)| Stmt::Match { value, arms });

    // `x = value`, `p.x = value`
    let assign = place(expr.clone())
        .then_ignore(just(Token::Eq))
        .then(expr.clone())
        .map(|(target, value)| Stmt::Assign { target, value });

    // `x += value` is stored as `x = x + value`
    let compound_op = compound_op();
    let compound_assign = place(expr.clone())
        .then(compound_op.clone())
        .then(expr.clone())
        .map_with_span(|((target, op), value), span: Span| {
            let current = target.to_expr();
            let value_span = current.1.start.min(value.1.start)..value.1.end.max(span.start);
            let value = (
                Expr::Binary(Box::new(current), op, Box::new(value)),
                value_span,
            );
            Stmt::Assign { target, value }
        });

    // `*p = value`, `(*p).x = value`, `*p += 1` – writing through a pointer.
    let deref_target = expr.clone().try_map(|e: Spanned<Expr>, span: Span| {
        if is_deref_place(&e.0) {
            Ok(e)
        } else {
            Err(PErr::expected_input_found(span, None, None))
        }
    });
    let deref_assign = deref_target
        .clone()
        .then_ignore(just(Token::Eq))
        .then(expr.clone())
        .map(|(target, value)| Stmt::DerefAssign { target, value });
    let deref_compound = deref_target
        .then(compound_op.clone())
        .then(expr.clone())
        .map(|((target, op), value)| {
            let span = target.1.start..value.1.end;
            let value = (Expr::Binary(Box::new(target.clone()), op, Box::new(value)), span);
            Stmt::DerefAssign { target, value }
        });

    let expr_stmt = expr.clone().map(Stmt::Expr);
    // Without `;` right before `}` it is the value of the block (see `settle`).
    let last_or_stmt = expr
        .clone()
        .then(just(Token::Semi).to(false).or(just(Token::RBrace).rewind().to(true)))
        .map(|(e, last)| if last { Stmt::Value(e) } else { Stmt::Expr(e) });

    // `for (mut i := 0, mut j := 9; i < j; i++, j--) { ... }`
    let header_stmt = choice((
        typed_let.clone(),
        infer_let.clone(),
        assign.clone(),
        compound_assign.clone(),
        deref_assign.clone(),
        deref_compound.clone(),
        expr_stmt.clone(),
    ))
    .map_with_span(|s, span| (s, span));
    let header_list = header_stmt
        .separated_by(just(Token::Comma))
        .boxed();
    let for_stmt = just(Token::For)
        .ignore_then(
            header_list
                .clone()
                .then_ignore(just(Token::Semi))
                .then(expr.clone().or_not())
                .then_ignore(just(Token::Semi))
                .then(header_list)
                .delimited_by(just(Token::LParen), just(Token::RParen))
                .labelled("`for (start; condition; step)`"),
        )
        .then(block.clone())
        .map(|(((init, cond), step), body)| Stmt::For {
            init,
            cond,
            step,
            body,
        });

    // `foreach (x in a) { ... }`, `foreach (mut x in a)`, `foreach (i in 1..10)`
    let range_op = just(Token::DotDot).to(true).or(just(Token::DotDotLt).to(false));
    let foreach_stmt = just(Token::Foreach)
        .ignore_then(
            just(Token::Mut)
                .or_not()
                .then(ident())
                .then_ignore(just(Token::In))
                .then(expr.clone())
                .then(range_op.then(expr.clone()).or_not())
                .delimited_by(just(Token::LParen), just(Token::RParen))
                .labelled("`foreach (item in array)`"),
        )
        .then(block.clone())
        .map(|((((m, var), first), range), body)| Stmt::Foreach {
            mutable: m.is_some(),
            var,
            iter: match range {
                // `foreach (i in 1..10)`: the loop over numbers (other ranges are iterators).
                None => match range_parts(&first) {
                    Some((lo, hi, inclusive, true)) => ForeachIter::Range { lo, hi, inclusive },
                    _ => ForeachIter::Items(first),
                },
                Some((inclusive, hi)) => ForeachIter::Range {
                    lo: first,
                    hi,
                    inclusive,
                },
            },
            body,
        });

    // `i32 x;` / `mut i32 x;` – the value comes later by `x = ...;`.
    let uninit = mut_kw
        .then(type_expr())
        .map(|(m, mut ty)| {
            let m = old_ptr_slot(m, &mut ty);
            (m.is_some(), ty)
        })
        .then(ident())
        .then_ignore(just(Token::Semi))
        .map(|((mutable, ty), name)| Stmt::Uninit { mutable, ty, name });

    // `const i32 N = 4;` inside a function.
    let const_stmt = const_kw()
        .ignore_then(type_expr())
        .then(ident())
        .then_ignore(just(Token::Eq))
        .then(expr.clone())
        .then_ignore(end_semi())
        .map(|((ty, name), value)| Stmt::Const { ty, name, value });

    let semi = end_semi;
    // `using (mut g := own DATA.lock()) { .push(x); }` – a variable for the block,
    // cleaned up at its end; `.x` / `.m()` inside mean its members.
    let using_stmt = just(Token::Using)
        .ignore_then(
            typed_let
                .clone()
                .or(infer_let.clone())
                .map_with_span(|s, span: Span| (s, span))
                // `using (DATA.lock())`: the value needs a name.
                .or(expr.clone().validate(|e, span: Span, emit| {
                    emit(PErr::custom(
                        span.clone(),
                        "`using` needs a named variable: write `using (g := own ...) { }`",
                    ));
                    (
                        Stmt::Let {
                            mutable: true,
                            ty: None,
                            name: ("_using".to_string(), span.clone()),
                            value: e,
                            colon_eq_with_type: None,
                        },
                        span,
                    )
                }))
                .delimited_by(just(Token::LParen), just(Token::RParen)),
        )
        .then(block.clone())
        .map(|((decl, decl_span), mut body)| {
            if let Stmt::Let { name, .. } = &decl {
                crate::ast::resolve_using(&mut body, &name.0);
            }
            let mut all = vec![(decl, decl_span)];
            all.extend(body);
            Stmt::Block(all)
        });
    let typed_let = typed_let.then_ignore(semi());
    let infer_let = infer_let.then_ignore(semi());
    let assign = assign.then_ignore(semi());
    let compound_assign = compound_assign.then_ignore(semi());
    let deref_assign = deref_assign.then_ignore(semi());
    let deref_compound = deref_compound.then_ignore(semi());

    // `asm("line", "line", in(reg) x, out("a2") y, const N);`
    let asm_reg = choice((
        select! { Token::Ident(r) if r == "reg" => None },
        select! { Token::Str(r) => Some(r) },
    ))
    .delimited_by(just(Token::LParen), just(Token::RParen))
    .labelled("`(reg)` or a register name like `(\"a2\")`");
    let asm_dir = choice((
        just(Token::In).to(AsmDir::In),
        select! { Token::Ident(d) if d == "out" => AsmDir::Out },
        select! { Token::Ident(d) if d == "lateout" => AsmDir::LateOut },
        select! { Token::Ident(d) if d == "inout" => AsmDir::InOut },
    ));
    let asm_operand = choice((
        just(Token::Const).ignore_then(expr.clone()).map(|value| AsmOperand { dir: AsmDir::Const, reg: None, value, place: None }),
        asm_dir.then(asm_reg).then(expr.clone()).try_map(|((dir, reg), value), span| {
            if dir == AsmDir::In {
                return Ok(AsmOperand { dir, reg, value, place: None });
            }
            match crate::ast::expr_to_place(&value) {
                Some(place) => Ok(AsmOperand { dir, reg, value, place: Some(place) }),
                None => Err(PErr::custom(span, "the result of `asm` goes into a variable or a field (`out(reg) x`)")),
            }
        }),
    ));
    let asm_stmt = just(Token::Asm)
        .ignore_then(
            asm_text()
                .then(just(Token::Comma).ignore_then(asm_operand).repeated())
                .then_ignore(just(Token::Comma).or_not())
                .delimited_by(just(Token::LParen), just(Token::RParen)),
        )
        .then_ignore(semi())
        .map(|(template, operands)| Stmt::Asm { template, operands });

    // `unsafe { ... }`
    let unsafe_stmt = just(Token::Unsafe).ignore_then(block.clone()).map(Stmt::Unsafe);
    // `const { ... }` – code that runs when the program is compiled (Rust's inline `const`).
    let const_block = just(Token::Const).ignore_then(block.clone()).map(Stmt::ConstBlock);
    // `{ ... }` – a block of its own.
    let block_stmt = block.clone().map(Stmt::Block);
    // `i32 fn fact(i32 n) { ... }` – a function seen only in this block.
    let fn_stmt = inner_fn.map(|f| Stmt::Func(Box::new(f)));

    choice((
        if_stmt,
        while_stmt,
        do_while,
        for_stmt,
        foreach_stmt,
        break_stmt,
        continue_stmt,
        match_stmt,
        return_stmt,
        let_tuple,
        const_block,
        const_stmt,
        uninit,
        typed_let,
        infer_let,
        assign,
        compound_assign,
        deref_assign,
        deref_compound,
        fn_stmt,
        unsafe_stmt,
        asm_stmt,
        using_stmt,
        block_stmt,
        last_or_stmt,
    ))
    .map_with_span(|s, span| (s, span))
    .boxed()
}

fn program(enums: EnumNames, generics: EnumNames, structs: EnumNames, methods: EnumNames) -> impl Parser<Token, Program, Error = PErr> {
    let mut expr: Recursive<'static, Token, Spanned<Expr>, PErr> = Recursive::declare();
    LENGTH.set(Some(expr.clone()));
    let mut stmt: Recursive<'_, Token, Spanned<Stmt>, PErr> = Recursive::declare();

    let raw_block = stmt
        .clone()
        .repeated()
        .delimited_by(just(Token::LBrace), just(Token::RBrace))
        .labelled("block `{ ... }`");
    let block = raw_block
        .clone()
        .validate(|mut b: Block, _span: Span, emit| {
            settle(&mut b, false, emit);
            b
        })
        .labelled("block `{ ... }`");

    let mut cond: Recursive<'_, Token, Spanned<Expr>, PErr> = Recursive::declare();
    cond.define(expr_parser(expr.clone(), cond.clone(), false, block.clone(), raw_block.clone(), enums.clone(), generics.clone(), structs.clone(), methods.clone()));
    let contracts = contracts(cond);
    let no_contracts = |what: &'static str| {
        contracts.clone().validate(move |mut c, _span, emit| refuse_contracts(&mut c, what, emit))
    };
    expr.define(expr_parser(expr.clone(), expr.clone(), true, block.clone(), raw_block.clone(), enums, generics, structs, methods));

    // `ret fn name<T>(params) where T : Trait { body }`
    let func = const_kw()
        .or_not()
        .then(just(Token::Unsafe).or_not())
        .then(type_expr())
        .then_ignore(just(Token::Fn))
        // a function may be called `copy` (`fs::copy`), though `copy` is a keyword
        .then(ident().or(just(Token::Copy).map_with_span(|_, span| ("copy".to_string(), span))))
        .then(generic_params().or_not())
        .then(params())
        .then(where_clauses())
        .then(contracts.clone())
        .then(block.clone().labelled("function body"))
        .map(|((((((((c, u), ret), name), generics), params), wheres), contracts), body)| Func {
            this_lt: None,
            this_amp: false,
            is_const: c.is_some(),
            by_move: false,
            is_unsafe: u.is_some(),
            track_caller: false,
            c_abi: false,
            intrinsic: false,
            variadic: false,
            c_export: false,
            export: false,
            section: None,
            panic_handler: false,
            test: None,
            ret,
            name,
            generics: generics.unwrap_or_default(),
            params,
            wheres,
            contracts,
            checks: Vec::new(),
            trusted: None,
            body,
        });

    // `extern "C" ret fn name(params);` – a function of a C library.
    // `extern "C" i32 fn printf(u8* fmt, ...);` – `...` at the end: more arguments may follow.
    let c_params = param()
        .then_ignore(just(Token::Comma))
        .repeated()
        .then(param().map(Some).or(just(Token::Ellipsis).to(None)).or_not())
        .delimited_by(just(Token::LParen), just(Token::RParen))
        .map(|(mut ps, last)| {
            let variadic = matches!(last, Some(None));
            if let Some(Some(p)) = last {
                ps.push(p);
            }
            (ps, variadic)
        })
        .labelled("parameters");
    // `extern "C" ret fn name(params) { body }` – a Flint function C can call.
    let c_func = just(Token::Unsafe)
        .map_with_span(|_, span: Span| span)
        .or_not()
        .then_ignore(extern_c())
        .then(type_expr())
        .then_ignore(just(Token::Fn))
        .then(ident())
        .then(c_params.clone())
        .then(contracts.clone())
        .then(
            just(Token::Semi)
                .to(None)
                .or(block.clone().labelled("function body").map(Some))
                .labelled("`;` (a C function) or a body `{ ... }` (a Flint function C can call)"),
        )
        .validate(|(((((u, ret), name), (params, variadic)), contracts), body), span, emit| {
            if variadic && body.is_some() {
                emit(PErr::custom(span, "a Flint function cannot take `...`; only C functions declared without a body can"));
            }
            if let (Some(u), None) = (&u, &body) {
                emit(PErr::custom(u.clone(), "`unsafe` is not needed: a C function without a body is always called inside `unsafe`"));
            }
            (((((u, ret), name), (params, variadic)), contracts), body)
        })
        .map(|(((((u, ret), name), (params, variadic)), contracts), body)| Func {
            this_lt: None,
            this_amp: false,
            is_const: false,
            by_move: false,
            is_unsafe: u.is_some(),
            track_caller: false,
            c_abi: body.is_none(),
            intrinsic: false,
            variadic: variadic && body.is_none(),
            c_export: body.is_some(),
            export: false,
            section: None,
            panic_handler: false,
            test: None,
            ret,
            name,
            generics: Vec::new(),
            params,
            wheres: Vec::new(),
            contracts,
            checks: Vec::new(),
            trusted: None,
            body: body.unwrap_or_default(),
        }).validate(|mut f, _span, emit| {
            if f.c_abi {
                refuse_rebind(&mut f.params, &mut |e| emit(e));
            }
            f
        });

    // `#[trackCaller]`, `#[unsafe(export)]`, `#[unsafe(section(".iram1"))]`,
    // `#[align(16)]` before an item (or a method).
    let attr_body = ident().then(
        select! { Token::Ident(w) => w }
            .then_ignore(just(Token::Eq))
            .then(select! { Token::Str(s) => s })
            .map(|(w, s)| AttrValue::Named(w, s))
            .or(select! { Token::Str(s) => AttrValue::Text(s), Token::Int(n) => AttrValue::Number(n), Token::Ident(w) => AttrValue::Word(w) })
            .delimited_by(just(Token::LParen), just(Token::RParen))
            .or(just(Token::Eq).ignore_then(select! { Token::Str(s) => AttrValue::Is(s) }))
            .or_not(),
    );
    let attr = just(Token::Hash)
        .ignore_then(
            just(Token::Unsafe)
                .ignore_then(attr_body.clone().delimited_by(just(Token::LParen), just(Token::RParen)))
                .map(|a| (true, a))
                .or(attr_body.map(|a| (false, a)))
                .delimited_by(just(Token::LBracket), just(Token::RBracket)),
        )
        .map_with_span(|(is_unsafe, (name, value)), span: Span| Attr { is_unsafe, name, value, span })
        .labelled("attribute `#[...]`");
    let func = func.boxed();
    let c_func = c_func.boxed();
    // A function inside a function: written like any other.
    let inner_fn = attr
        .clone()
        .repeated()
        .then(just(Token::Pub).map_with_span(|_, span: Span| span).or_not())
        .then(c_func.clone().or(func.clone()))
        .validate(|((attrs, p), f), _span, emit| {
            if let Some(p) = p {
                emit(PErr::custom(p, "`pub` is not written on a function inside another one: only the block it is written in sees it"));
            }
            let test = attrs.iter().find(|a| a.name.0 == "test").map(|a| a.span.clone());
            match apply_attrs(attrs, Item::Func(f), &mut |span, msg| emit(PErr::custom(span, msg))) {
                Item::Func(f) if f.test.is_some() => {
                    emit(PErr::custom(test.unwrap_or(f.name.1.clone()), "a function inside another one cannot be a test: `flint test` cannot call it; write it outside"));
                    f
                }
                Item::Func(f) => f,
                _ => unreachable!(),
            }
        })
        .boxed();
    stmt.define(stmt_parser(stmt.clone(), expr.clone(), block.clone(), raw_block, inner_fn));

    // `extern "C" { i32 fn getTime(); ... }` – more functions of a C library.
    let c_block_fn = type_expr()
        .then_ignore(just(Token::Fn))
        .then(ident())
        .then(c_params)
        .then(contracts.clone())
        .then_ignore(just(Token::Semi).labelled("`;` (functions in `extern \"C\" { }` have no body)"))
        .map(|(((ret, name), (params, variadic)), contracts)| Func {
            this_lt: None,
            this_amp: false,
            is_const: false,
            by_move: false,
            is_unsafe: false,
            track_caller: false,
            c_abi: true,
            intrinsic: false,
            variadic,
            c_export: false,
            export: false,
            section: None,
            panic_handler: false,
            test: None,
            ret,
            name,
            generics: Vec::new(),
            params,
            wheres: Vec::new(),
            contracts,
            checks: Vec::new(),
            trusted: None,
            body: Vec::new(),
        }).validate(|mut f, _span, emit| {
            refuse_rebind(&mut f.params, &mut |e| emit(e));
            f
        });

    // `extern T fn atomicLoad<T>(...) where T : Copy;` – a function the
    // compiler provides (only in the standard library).
    // `const extern usize fn textLen(string text);` can also run when compiling.
    let intrinsic = const_kw()
        .or_not()
        .then(just(Token::Unsafe).or_not())
        .then_ignore(just(Token::Extern))
        .then(type_expr())
        .then_ignore(just(Token::Fn))
        .then(ident().or(just(Token::Copy).map_with_span(|_, span| ("copy".to_string(), span))))
        .then(generic_params().or_not())
        .then(params())
        .then(where_clauses())
        .then_ignore(no_contracts("an `extern` function"))
        .then_ignore(just(Token::Semi).labelled("`;` (an `extern` function has no body)"))
        .map(|((((((c, u), ret), name), generics), params), wheres)| Func {
            this_lt: None,
            this_amp: false,
            is_const: c.is_some(),
            by_move: false,
            is_unsafe: u.is_some(),
            track_caller: false,
            c_abi: false,
            intrinsic: true,
            variadic: false,
            c_export: false,
            export: false,
            section: None,
            panic_handler: false,
            test: None,
            ret,
            name,
            generics: generics.unwrap_or_default(),
            params,
            wheres,
            contracts: Contracts::default(),
            checks: Vec::new(),
            trusted: None,
            body: Vec::new(),
        }).validate(|mut f, _span, emit| {
            refuse_rebind(&mut f.params, &mut |e| emit(e));
            f
        });

    // `[extern "C"] [copy] struct Name { type field; ... }`
    let field_decl = just(Token::Pub)
        .or_not()
        .then(type_expr())
        .then(ident())
        .then_ignore(just(Token::Semi))
        .map(|((p, ty), name)| FieldDecl { ty, name, is_pub: p.is_some() });
    let struct_decl = extern_c()
        .or_not()
        .then(just(Token::Copy).or_not())
        .then(choice((
            just(Token::Struct).to(false),
            // `union` is a keyword only here, so `Set::union` stays a name (like Rust).
            filter(|t: &Token| matches!(t, Token::Ident(n) if n == "union")).to(true),
        )))
        .then(ident())
        .then(lt_generic_params().or_not())
        .then(where_clauses())
        .then(
            field_decl
                .repeated()
                .delimited_by(just(Token::LBrace), just(Token::RBrace)),
        )
        .map(|((((((c, copy), union), name), generics), wheres), fields)| StructDecl {
            name,
            union,
            copy: copy.is_some(),
            c_layout: c.is_some(),
            packed: false,
            align: None,
            lts: generics.as_ref().map(|g| g.0.clone()).unwrap_or_default(),
            generics: generics.map(|g| g.1).unwrap_or_default(),
            wheres,
            fields,
        });

    // `[copy] enum Name [: type] { A, B = 2, C(f32), D { f32 w, f32 h }, } [= A;]`
    let variant_value = just(Token::Minus)
        .or_not()
        .then(select! { Token::Int(v) => v.clone() })
        .map_with_span(|(neg, v), span| (v, neg.is_some(), span));
    let variant_field = type_expr().then(ident()).map(|(ty, name)| FieldDecl { ty, name, is_pub: true });
    let variant_data = type_expr()
        .separated_by(just(Token::Comma))
        .at_least(1)
        .allow_trailing()
        .delimited_by(just(Token::LParen), just(Token::RParen))
        .map(VariantData::Tuple)
        .or(variant_field
            .separated_by(just(Token::Comma))
            .at_least(1)
            .allow_trailing()
            .delimited_by(just(Token::LBrace), just(Token::RBrace))
            .map(VariantData::Named))
        .or_not()
        .map(|d| d.unwrap_or(VariantData::None));
    let variant = ident()
        .then(variant_data)
        .then(just(Token::Eq).ignore_then(variant_value).or_not())
        .map(|((name, data), value)| VariantDecl { name, data, value });
    let enum_decl = just(Token::Copy)
        .map_with_span(|_, span| span)
        .or_not()
        .then_ignore(just(Token::Enum))
        .then(ident())
        .then(lt_generic_params().or_not())
        .then(just(Token::Colon).ignore_then(ident()).or_not())
        .then(where_clauses())
        .then(
            variant
                .separated_by(just(Token::Comma))
                .allow_trailing()
                .delimited_by(just(Token::LBrace), just(Token::RBrace)),
        )
        .then(just(Token::Eq).ignore_then(ident()).then_ignore(just(Token::Semi)).or_not())
        .map(|((((((copy, name), generics), repr), wheres), variants), default)| EnumDecl {
            name,
            lts: generics.as_ref().map(|g| g.0.clone()).unwrap_or_default(),
            generics: generics.map(|g| g.1).unwrap_or_default(),
            wheres,
            copy,
            repr,
            variants,
            align: None,
            default,
        });

    // methods: `ret fn name([mut | own] this, params) { body }` or without `this`
    // `this`, `mut this`, `own this`; the borrows also `&this`, `&mut this` and with a
    // lifetime `&'a this`, `&'a mut this`.
    let receiver = just(Token::Amp)
        .map_with_span(|_, span: Span| span)
        .or_not()
        .then(select! { Token::Lifetime(n) => n }.map_with_span(|n, span: Span| (n, span)).or_not())
        .then(mode())
        .then_ignore(just(Token::This))
        .map_with_span(|((amp, lt), m), span: Span| {
            let mode = m.map(|m| m.0).unwrap_or(Mode::Read);
            let word = match mode { Mode::Mut => "mut ", Mode::Own => "own ", Mode::Read => "" };
            let wrong = match (&amp, &lt, mode) {
                (_, Some((n, at)), Mode::Own) => Some((at.clone(), format!("the lifetime `'{n}` stands on `own this`, which borrows nothing"))),
                (None, Some((n, at)), _) => Some((at.clone(), format!("a lifetime is written behind `&`, like in Rust: `&'{n} {word}this`"))),
                (Some(at), None, Mode::Own) => Some((at.clone(), "write `own this` (the value itself) or `&this` (a borrow of it)".to_string())),
                _ => None,
            };
            ((mode, span), lt, amp.is_some(), wrong)
        });
    let method_params = receiver
        .map(|(r, lt, amp, wrong)| (Some(r), lt, amp, wrong))
        .then(just(Token::Comma).ignore_then(param()).repeated())
        .then_ignore(just(Token::Comma).or_not())
        .or(params_inner().map(|ps| ((None, None, false, None), ps)))
        // (after the choice: an error inside `or` would make it look at the other form)
        .validate(|((r, lt, amp, wrong), ps), _, emit| {
            if let Some((at, text)) = wrong {
                emit(PErr::custom(at, text));
            }
            ((r, lt, amp), ps)
        })
        .delimited_by(just(Token::LParen), just(Token::RParen))
        .labelled("parameters");
    let method_head = type_expr()
        .then_ignore(just(Token::Fn))
        .then(ident().or(just(Token::Copy).map_with_span(|_, span| ("copy".to_string(), span))))
        .then(generic_params().or_not())
        .then(method_params)
        .then(where_clauses())
        .then(contracts.clone());
    let method = attr
        .clone()
        .repeated()
        .then(just(Token::Pub).map_with_span(|_, span: Span| span).or_not())
        .then(const_kw().or_not())
        .then(just(Token::Unsafe).or_not())
        .then(just(Token::Extern).or_not())
        .then(method_head.clone())
        .then(just(Token::Semi).to(None).or(block.clone().labelled("method body").map(Some)))
        .map(|((((((attrs, pub_span), c), u), ext), (((((ret, name), generics), ((receiver, this_lt, this_amp), params)), wheres), contracts)), body)| (attrs, Method {
            receiver,
            has_body: body.is_some(),
            is_extern: ext.is_some(),
            pub_span,
            func: Func {
                this_lt,
                this_amp,
                is_const: c.is_some(),
                by_move: false,
                is_unsafe: u.is_some(),
                track_caller: false,
                c_abi: false,
                intrinsic: false,
            variadic: false,
            c_export: false,
            export: false,
            section: None,
            panic_handler: false,
            test: None,
                ret,
                name,
                generics: generics.unwrap_or_default(),
                params,
                wheres,
                contracts,
                checks: Vec::new(),
                trusted: None,
                body: body.unwrap_or_default(),
            },
        }))
        .validate(|(attrs, mut m), _span, emit| {
            if !m.has_body {
                refuse_rebind(&mut m.func.params, &mut |e| emit(e));
                refuse_contracts(&mut m.func.contracts, "a method without a body", emit);
            }
            method_attrs(attrs, &mut m.func, &mut |span, msg| emit(PErr::custom(span, msg)));
            m
        });
    // `const i32 MAX_HP = 100;` in an `impl`, `const u32 SIDES;` in a trait.
    let assoc_const = just(Token::Pub)
        .map_with_span(|_, span: Span| span)
        .or_not()
        .then(const_kw().to(None).or(just(Token::Static).map_with_span(|_, span: Span| Some(span))))
        .then(type_expr())
        .then(ident())
        .then(just(Token::Eq).ignore_then(expr.clone()).or_not())
        .then_ignore(end_semi())
        .validate(|((((pub_span, is_static), mut ty), name), value), _span, emit| {
            ty.0.mark_ptr_slot(false);
            if let Some(at) = is_static {
                emit(PErr::custom(at, format!("a `static` cannot stand inside an `impl` or a trait: write `const` here, or declare `static {} {} = ...;` outside", ty.0, name.0)));
            }
            match take_mark(&mut ty.0) {
                Mode::Read => {}
                Mode::Mut => emit(PErr::custom(ty.1.start..ty.1.start + 3, format!("a `const` never changes, so it cannot be `mut`: write `const {} {}`", ty.0, name.0))),
                Mode::Own => emit(PErr::custom(ty.1.start..ty.1.start + 3, format!("a constant always owns its value; write `const {} {}` without `own`", ty.0, name.0))),
            }
            AssocConst { ty, name, value, pub_span }
        });
    // What stands in an `impl` or a trait: a method, `type Output ...;`, a constant.
    enum Member<M, T> {
        Method(M),
        Type(T),
        Const(AssocConst),
    }
    // `impl Name`, `impl<T> Pair<T>`, `impl Trait for Name`, `impl<T> Trait for Pair<T>`
    // `impl AsBytes for u8[]`: a slice is named `u8[]`.
    // `impl<T, usize N> AsRef<T[]> for T[N]`: every array, named `T[N]`.
    // `impl MyTrait for (string, u16)`: a tuple type, named by its text.
    let tuple_target = just(Token::LParen).rewind().ignore_then(type_expr()).map_with_span(|t, span| ((type_expr_text(&t.0), span), Some(t)));
    let impl_target = ident()
        .then(
            just(Token::LBracket)
                .ignore_then(ident().or_not())
                .then_ignore(just(Token::RBracket))
                .map_with_span(|len, s: Span| (len, s))
                .or_not(),
        )
        .map(|((name, span), slice)| match slice {
            Some((None, s)) => (format!("{name}[]"), span.start..s.end),
            Some((Some((len, _)), s)) => (format!("{name}[{len}]"), span.start..s.end),
            None => (name, span),
        })
        .map(|t| (t, None))
        .or(tuple_target)
        .then(lt_type_args().or_not())
        .map(|(t, a)| {
            let (lts, args) = a.unwrap_or_default();
            ((t, args), lts)
        });
    let unsafe_kw = just(Token::Unsafe).map_with_span(|_, span: Span| span).or_not();
    let impl_block = unsafe_kw
        .clone()
        .then_ignore(just(Token::Impl))
        .then(generic_params().or_not())
        .then(
            ident()
                .then(lt_type_args().or_not())
                .then_ignore(just(Token::For))
                .then(impl_target.clone())
                .map(|((tr, targs), target)| {
                    let (lts, targs) = targs.unwrap_or_default();
                    (Some((tr, lts, targs.unwrap_or_default())), target)
                })
                .or(impl_target.map(|target| (None, target))),
        )
        .then(where_clauses())
        .then(
            just(Token::Type)
                .ignore_then(ident())
                .then_ignore(just(Token::Eq))
                .then(type_expr())
                .then_ignore(just(Token::Semi))
                .map(Member::Type)
                .or(method.map(Member::Method))
                .or(assoc_const.clone().map(Member::Const))
                .repeated()
                .delimited_by(just(Token::LBrace), just(Token::RBrace)),
        )
        .validate(|((((unsafe_at, generics), (trait_name, (((target, target_tuple), args), target_lts))), wheres), items), _span, emit| {
            // `impl MyTrait for Result<T, E>`: a type of the language, handled like a tuple.
            let (mut target, mut target_tuple, mut args) = (target, target_tuple, args);
            if target.0 == "Result" && target_tuple.is_none() {
                if let Some(a) = args.take() {
                    let t = TypeExpr::Generic { name: target.0.clone(), args: a, mark: Mode::Read };
                    target.0 = type_expr_text(&t);
                    target_tuple = Some((t, target.1.clone()));
                }
            }
            if let (Some(at), None) = (&unsafe_at, &trait_name) {
                emit(PErr::custom(at.clone(), "only an `impl` of a trait can be `unsafe` (`unsafe impl Send for ...`); mark the methods with `unsafe` instead"));
            }
            let mut methods = Vec::new();
            let mut assoc = Vec::new();
            let mut consts = Vec::new();
            for it in items {
                match it {
                    Member::Method(m) => methods.push(m),
                    Member::Type(a) => assoc.push(a),
                    Member::Const(c) => consts.push(c),
                }
            }
            let (trait_name, trait_lts, trait_args) = match trait_name {
                Some((t, l, a)) => (Some(t), l, a),
                None => (None, Vec::new(), Vec::new()),
            };
            // An impl of a generic trait (`impl Mul<f64>`, `impl Index<string>`):
            // a type may have it once for each list of arguments, so the names
            // of its methods include them (`mul[f64]`).
            if trait_name.is_some() {
                for m in &mut methods {
                    refuse_contracts(&mut m.func.contracts, "a method of a trait", emit);
                }
                if !trait_args.is_empty() {
                    for m in &mut methods {
                        m.func.name.0 = variant_name(&m.func.name.0, &trait_args);
                    }
                }
            }
            ImplBlock {
            generics: generics.unwrap_or_default(),
            trait_name,
            trait_args,
            trait_lts,
            target_lts,
            target,
            target_tuple,
            target_args: args.unwrap_or_default(),
            wheres,
            methods,
            assoc,
            consts,
            unsafe_at,
        }});

    // `trait Name { ret fn name(this, Self other); ... }`
    // A method with a body is the default for types whose `impl` leaves it out.
    let trait_method = attr
        .clone()
        .repeated()
        .then(just(Token::Unsafe).or_not())
        .then(method_head)
        .then(just(Token::Semi).to(None).or(block.clone().labelled("method body").map(Some)))
        .map(|(((attrs, u), (((((ret, name), generics), ((receiver, this_lt, this_amp), params)), wheres), contracts)), body)| {
            (attrs, Method {
                receiver,
                has_body: body.is_some(),
                is_extern: false,
                pub_span: None,
                func: Func {
                    this_lt,
                    this_amp,
                    is_const: false,
                    by_move: false,
                    is_unsafe: u.is_some(),
                    track_caller: false,
                    c_abi: false,
                    intrinsic: false,
            variadic: false,
            c_export: false,
            export: false,
            section: None,
            panic_handler: false,
            test: None,
                    ret,
                    name,
                    generics: generics.unwrap_or_default(),
                    params,
                    wheres,
                    contracts,
                    checks: Vec::new(),
                    trusted: None,
                    body: body.unwrap_or_default(),
                },
            })
        })
        .validate(|(attrs, mut m), _span, emit| {
            refuse_contracts(&mut m.func.contracts, "a method of a trait", emit);
            method_attrs(attrs, &mut m.func, &mut |span, msg| emit(PErr::custom(span, msg)));
            m
        });
    let trait_decl = unsafe_kw
        .then_ignore(just(Token::Trait))
        .then(ident())
        .then(trait_params().or_not())
        .then(just(Token::Colon).ignore_then(ident().separated_by(just(Token::Comma)).at_least(1)).or_not())
        .then(
            just(Token::Type)
                .ignore_then(ident())
                .then(just(Token::Colon).ignore_then(bounds()).or_not())
                .then_ignore(just(Token::Semi))
                .map(Member::Type)
                .or(trait_method.map(Member::Method))
                .or(assoc_const.map(Member::Const))
                .repeated()
                .delimited_by(just(Token::LBrace), just(Token::RBrace)),
        )
        .map(|((((unsafe_at, name), generics), supers), items)| {
            let mut methods = Vec::new();
            let mut assoc = Vec::new();
            let mut assoc_bounds = Vec::new();
            let mut consts = Vec::new();
            for it in items {
                match it {
                    Member::Method(m) => methods.push(m),
                    Member::Const(c) => consts.push(c),
                    Member::Type((a, b)) => {
                        assoc_bounds.extend(b.map(|b| where_clause(a.clone(), b)));
                        assoc.push(a);
                    }
                }
            }
            let (lts, generics) = generics.unwrap_or_default();
            TraitDecl { name, lts, generics, assoc, assoc_bounds, supers: supers.unwrap_or_default(), methods, consts, is_unsafe: unsafe_at.is_some() }
        });

    // `type Name = Target;`
    let type_alias = just(Token::Type)
        .ignore_then(ident())
        .then_ignore(just(Token::Eq))
        .then(type_expr())
        .then_ignore(just(Token::Semi))
        .map(|(name, target)| TypeAlias { name, target });

    // Global variables: `const type NAME = value;`, `static [mut] type NAME = value;`
    // (`mut` is parsed as the mark of the type and taken off here). The old forms
    // without a keyword and with `inline` / `readonly` are parsed to explain them.
    #[derive(Clone, Copy, PartialEq)]
    enum Kw {
        Const,
        Static,
        Inline,
        Readonly,
    }
    let old_kw = ident().try_map(|(n, span): Spanned<String>, _| match n.as_str() {
        "inline" => Ok(Kw::Inline),
        "readonly" => Ok(Kw::Readonly),
        _ => Err(PErr::custom(span, "")),
    });
    let global_kw = const_kw()
        .to(Kw::Const)
        .or(just(Token::Static).to(Kw::Static))
        .or(old_kw)
        .map_with_span(|k, span| (k, span));
    let typed_global = global_kw
        .or_not()
        .then(type_expr())
        .then(ident())
        .then(just(Token::Eq).ignore_then(expr.clone()).or_not())
        .then_ignore(end_semi())
        .map(|(((kw, mut ty), name), value)| {
            ty.0.mark_ptr_slot(false);
            let mark = take_mark(&mut ty.0);
            let mut bad = None;
            let t = ty.0.to_string();
            let n = name.0.clone();
            let kind = match (kw, mark) {
                (Some((Kw::Const, _)), Mode::Mut) => {
                    bad = Some((
                        ty.1.start..ty.1.start + 3,
                        "a `const` cannot be `mut`".to_string(),
                        format!("a `const` never changes; for a global that changes write `static mut {t} {n} = ...;`"),
                    ));
                    GlobalKind::Const
                }
                (Some((Kw::Const, _)), _) => GlobalKind::Const,
                (Some((Kw::Static, _)), Mode::Mut) => GlobalKind::Mut,
                (Some((Kw::Static, _)), _) => GlobalKind::Static,
                (Some((Kw::Inline, s)), _) => {
                    bad = Some((
                        s,
                        "`inline` is not used any more".to_string(),
                        format!("write `const {t} {n} = ...;` – a `const` is put in at every place where it is used"),
                    ));
                    GlobalKind::Const
                }
                (Some((Kw::Readonly, s)), _) => {
                    bad = Some((
                        s,
                        "`readonly` is not used any more".to_string(),
                        format!(
                            "globals get their values when the program is compiled: write `static {t} {n} = ...;` (the value may call `const fn` functions); a value computed while the program runs belongs in a variable in `main`"
                        ),
                    ));
                    GlobalKind::Static
                }
                (None, m) => {
                    let mut_ = m == Mode::Mut;
                    bad = Some((
                        name.1.clone(),
                        format!("a global variable must be declared `const` or `static`"),
                        if mut_ {
                            format!("write `static mut {t} {n} = ...;`")
                        } else {
                            format!("write `const {t} {n} = ...;` (put in at every use) or `static {t} {n} = ...;` (stored once)")
                        },
                    ));
                    if mut_ { GlobalKind::Mut } else { GlobalKind::Static }
                }
            };
            if mark == Mode::Own && bad.is_none() {
                bad = Some((
                    ty.1.clone(),
                    "`own` is not used on global variables".to_string(),
                    "a global always owns its value; remove `own`".to_string(),
                ));
            }
            GlobalDecl {
                kind,
                ty: Some(ty),
                name,
                value,
                bad,
                export: false,
                section: None,
            }
        });
    // `NAME := value;` – parsed only to explain that a global needs a type.
    let untyped_global = just(Token::Mut)
        .or_not()
        .then(ident())
        .then_ignore(just(Token::ColonEq))
        .then(expr.clone())
        .then_ignore(end_semi())
        .map(|((m, name), value)| GlobalDecl {
            kind: if m.is_some() { GlobalKind::Mut } else { GlobalKind::Static },
            ty: None,
            name,
            value: Some(value),
            bad: None,
            export: false,
            section: None,
        });

    let pub_kw = just(Token::Pub).map_with_span(|_, span: Span| span).or_not();
    let c_block = extern_c().ignore_then(
        attr.clone()
            .repeated()
            .then(pub_kw.clone())
            .then(c_block_fn)
            .validate(|((attrs, p), f), _span, emit| {
                let item = apply_attrs(attrs, Item::Func(f), &mut |span, msg| emit(PErr::custom(span, msg)));
                (p.is_some(), item)
            })
            .repeated()
            .delimited_by(just(Token::LBrace), just(Token::RBrace)),
    );
    let item = attr.repeated()
        .then(pub_kw)
        .then(choice((
            type_alias.map(Item::Alias),
            struct_decl.map(Item::Struct),
            enum_decl.map(Item::Enum),
            impl_block.map(Item::Impl),
            trait_decl.map(Item::Trait),
            c_func.map(Item::Func),
            func.map(Item::Func),
            intrinsic.map(Item::Func),
            typed_global.map(Item::Global),
            untyped_global.map(Item::Global),
            just(Token::Asm)
                .ignore_then(asm_text().then_ignore(just(Token::Comma).or_not()).delimited_by(just(Token::LParen), just(Token::RParen)))
                .then_ignore(just(Token::Semi).labelled("`;`"))
                .map(Item::Asm),
        )))
        .validate(|((attrs, p), item), _span, emit| {
            let item = apply_attrs(attrs, item, &mut |span, msg| emit(PErr::custom(span, msg)));
            if let (Some(p), Item::Impl(_)) = (&p, &item) {
                emit(PErr::custom(
                    p.clone(),
                    "`pub` is not written on `impl`; mark the methods inside it with `pub`",
                ));
            }
            (p.is_some(), item)
        });
    c_block
        .or(item.map(|i| vec![i]))
    .repeated()
    .then_ignore(end())
    .map(|items| {
        let mut program = Program {
            same_names: Default::default(),
            consts: Default::default(),
            aliases: Vec::new(),
            structs: Vec::new(),
            enums: Vec::new(),
            impls: Vec::new(),
            traits: Vec::new(),
            funcs: Vec::new(),
            globals: Vec::new(),
            global_asm: Vec::new(),
            asks_sizes: false,
            asks_traits: Default::default(),
            warnings: Vec::new(),
            open_uses: Default::default(),
            vis: Visibility::default(),
            lifetimes: crate::tables::HashMap::default(),
        };
        for (is_pub, item) in items.into_iter().flatten() {
            if is_pub {
                let name = match &item {
                    Item::Alias(a) => Some(&a.name.0),
                    Item::Struct(s) => Some(&s.name.0),
                    Item::Enum(e) => Some(&e.name.0),
                    Item::Trait(t) => Some(&t.name.0),
                    Item::Func(f) => Some(&f.name.0),
                    Item::Global(g) => Some(&g.name.0),
                    Item::Impl(_) | Item::Asm(_) => None,
                };
                if let Some(n) = name {
                    program.vis.pub_items.insert(n.clone());
                }
            }
            match item {
                Item::Alias(a) => program.aliases.push(a),
                Item::Struct(s) => program.structs.push(s),
                Item::Enum(e) => program.enums.push(e),
                Item::Impl(i) => program.impls.push(i),
                Item::Trait(t) => program.traits.push(t),
                Item::Func(f) => program.funcs.push(f),
                Item::Global(g) => program.globals.push(g),
                Item::Asm(a) => program.global_asm.push(a),
            }
        }
        program
    })
}

/// Names declared in other modules that the parser must know about (see `parse`).
#[derive(Default, Clone)]
pub struct ExtraNames {
    /// Names (without the module) of everything declared with `<...>`, for the type
    /// arguments of methods (`x.next<T>()`): the type of `x` is not known yet.
    pub methods: HashSet<String>,
    pub enums: HashSet<String>,
    pub generics: HashSet<String>,
    pub structs: HashSet<String>,
}

#[allow(dead_code)]
pub fn parse(tokens: Vec<(Token, Span)>, src_len: usize) -> Result<Program, Vec<Diag>> {
    parse_module(tokens, src_len, &ExtraNames::default()).map(|mut p| {
        p.enums.insert(0, option_decl("T"));
        p
    })
}

/// Parses one file; `end` is the offset just after its last byte. The built-in
/// `Option` is not added (the module loader adds it once).
pub fn parse_module(mut tokens: Vec<(Token, Span)>, end: usize, extra: &ExtraNames) -> Result<Program, Vec<Diag>> {
    let enums: HashSet<String> = tokens
        .windows(2)
        .filter_map(|w| match (&w[0].0, &w[1].0) {
            (Token::Enum, Token::Ident(name)) => Some(name.clone()),
            _ => None,
        })
        .chain(std::iter::once("Option".to_string()))
        .chain(extra.enums.iter().cloned())
        .collect();
    // Generic functions and structs (`fn max<`, `struct Pair<`): only their
    // names take type arguments inside expressions (`max<i32>(..)`).
    let generics: HashSet<String> = tokens
        .windows(3)
        .filter_map(|w| match (&w[0].0, &w[1].0, &w[2].0) {
            (Token::Fn | Token::Struct | Token::Enum, Token::Ident(name), Token::Lt) => Some(name.clone()),
            (Token::Ident(u), Token::Ident(name), Token::Lt) if u == "union" => Some(name.clone()),
            _ => None,
        })
        .chain(std::iter::once("Option".to_string()))
        .chain(extra.generics.iter().cloned())
        .collect();
    // Struct names: `Point::origin()` calls a function of the struct.
    let structs: HashSet<String> = tokens
        .windows(2)
        .filter_map(|w| match (&w[0].0, &w[1].0) {
            (Token::Struct, Token::Ident(name)) => Some(name.clone()),
            (Token::Ident(u), Token::Ident(name)) if u == "union" => Some(name.clone()),
            _ => None,
        })
        .chain(extra.structs.iter().cloned())
        .collect();
    let methods: HashSet<String> = generics.iter().chain(&extra.methods).cloned().collect();
    mark_of_trait(&mut tokens);
    mark_lengths(&mut tokens, &[&enums, &structs]);
    CALC.set(crate::const_args::find(&tokens, &generics));
    let (generics, methods) = (Rc::new(generics), Rc::new(methods));
    let parser = program(Rc::new(enums), generics.clone(), Rc::new(structs), methods.clone());
    let parse = |tokens: Vec<(Token, Span)>| parser.parse(Stream::from_iter(end..end + 1, tokens.into_iter()));
    TELL.set(false);
    if let Ok(p) = parse(tokens.clone()) {
        return Ok(p);
    }
    // There is a mistake: once more, to say what it is.
    TELL.set(true);
    let mut errors: Vec<Diag> = match parse(tokens.clone()) {
        Ok(p) => return Ok(p),
        Err(errors) => errors.into_iter().filter_map(|e| e.0).map(|e| to_diag(*e)).collect(),
    };
    if let Some(d) = errors.first_mut() {
        let at = d.span.start;
        let calc = crate::const_args::cut_off(&tokens, &generics, at).or_else(|| crate::const_args::without_braces(&tokens, &generics, &methods, at));
        if let Some(at) = calc.filter(|_| d.msg != CALC_MSG) {
            *d = Diag::new(at, CALC_MSG);
        }
        if d.msg == CALC_MSG {
            d.label("put `{ }` around this").help(CALC_HELP);
        }
    }
    Err(errors)
}

/// The built-in `enum Option<T> { Some(T), None }`. Its spans are empty, so it
/// is never confused with code in the file.
pub fn option_decl(param: &str) -> EnumDecl {
    let at = |n: &str| (n.to_string(), 0..0);
    EnumDecl {
        name: at("Option"),
        lts: Vec::new(),
        generics: vec![GenericParam { name: at(param), const_ty: None, pack: false, default: None }],
        wheres: Vec::new(),
        copy: None,
        repr: None,
        align: None,
        variants: vec![
            VariantDecl {
                name: at("Some"),
                data: VariantData::Tuple(vec![(TypeExpr::Named { name: param.to_string(), mark: Mode::Read, legacy: None }, 0..0)]),
                value: None,
            },
            VariantDecl { name: at("None"), data: VariantData::None, value: None },
        ],
        default: None,
    }
}

fn to_diag(e: Simple<Token>) -> Diag {
    let found = e
        .found()
        .map(|t| t.to_string())
        .unwrap_or_else(|| "end of file".to_string());

    let mut expected: Vec<String> = e
        .expected()
        .map(|t| match t {
            Some(t) => t.to_string(),
            None => "end of file".to_string(),
        })
        .collect();
    expected.sort();
    expected.dedup();

    let mut d = match e.reason() {
        SimpleReason::Unclosed { span, delimiter } => {
            let mut d = Diag::new(e.span(), format!("unclosed delimiter {delimiter}"));
            d.note(span.clone(), "opened here");
            d
        }
        SimpleReason::Custom(msg) => Diag::new(e.span(), msg.clone()),
        SimpleReason::Unexpected => match e.label() {
            Some(what) => Diag::new(e.span(), format!("expected {what}, found {found}")),
            None => Diag::new(e.span(), format!("unexpected {found}")),
        },
    };
    if !expected.is_empty() {
        d.label(format!("expected {}", expected.join(", ")));
    }
    d
}

/// `#[unsafe(name)]` or `#[unsafe(name("value"))]` before an item.
#[derive(Clone)]
struct Attr {
    is_unsafe: bool,
    name: Spanned<String>,
    value: Option<AttrValue>,
    span: Span,
}

/// The value in the parentheses of an attribute.
#[derive(Clone)]
enum AttrValue {
    Text(String),
    Number(String),
    Word(String),
    /// `(expected = "text")`
    Named(String, String),
    /// `= "text"` without parentheses: `#[ignore = "slow"]`
    Is(String),
}

/// The attributes before a method: `#[trackCaller]` and `#[proof(trusted)]`.
fn method_attrs(attrs: Vec<Attr>, f: &mut Func, emit: &mut dyn FnMut(Span, String)) {
    for a in attrs {
        if a.name.0 == "trackCaller" {
            track_caller(&a, f, emit);
        } else if a.name.0 == "proof" {
            trusted(&a, f, emit);
        } else {
            emit(a.name.1.clone(), format!("`{}` cannot be written before a method; only `#[trackCaller]` and `#[proof(trusted)]` can", a.name.0));
        }
    }
}

fn track_caller(a: &Attr, f: &mut Func, emit: &mut dyn FnMut(Span, String)) {
    if a.is_unsafe {
        emit(a.span.clone(), "`trackCaller` is not unsafe: write `#[trackCaller]`".to_string());
    }
    if a.value.is_some() {
        emit(a.span.clone(), "`trackCaller` takes no value: `#[trackCaller]`".to_string());
    }
    if f.track_caller {
        emit(a.span.clone(), "`trackCaller` is written twice".to_string());
    }
    if f.c_abi || f.c_export {
        emit(a.span.clone(), "`#[trackCaller]` cannot be used on an `extern \"C\"` function: C does not say where it calls from".to_string());
    } else {
        f.track_caller = true;
    }
}

/// `#[proof(trusted)]`: the contract is believed, the body (if any) is not proven.
fn trusted(a: &Attr, f: &mut Func, emit: &mut dyn FnMut(Span, String)) {
    if a.is_unsafe {
        emit(a.span.clone(), "`proof` is not written in `unsafe`: `#[proof(trusted)]`".to_string());
    }
    if !matches!(&a.value, Some(AttrValue::Word(w)) if w == "trusted") {
        emit(a.span.clone(), "`proof` knows only `trusted`: `#[proof(trusted)]` says that the function keeps its `req` and `ens` without a proof".to_string());
    } else if f.trusted.is_some() {
        emit(a.span.clone(), "`proof` is written twice".to_string());
    } else if f.intrinsic {
        emit(a.span.clone(), "`#[proof(trusted)]` needs a function with a body or an `extern \"C\"` function".to_string());
    } else {
        f.trusted = Some(a.span.clone());
    }
}

/// The attributes of the language (`derive` and `deriveMacro` are gone before parsing).
pub const ATTRIBUTES: [&str; 10] = ["export", "section", "panicHandler", "packed", "align", "trackCaller", "proof", "test", "ignore", "shouldPanic"];

/// Puts the attributes on the function or static they stand before, and reports
/// the ones that do not fit.
fn apply_attrs(attrs: Vec<Attr>, mut item: Item, emit: &mut dyn FnMut(Span, String)) -> Item {
    let mut seen: Vec<String> = Vec::new();
    let mut tests: Vec<Attr> = Vec::new();
    for a in attrs {
        let name = a.name.0.as_str();
        if !ATTRIBUTES.contains(&name) {
            emit(a.name.1.clone(), format!("unknown attribute `{name}`; Flint knows `#[unsafe(export)]`, `#[unsafe(section(\".name\"))]`, `#[panicHandler]`, `#[trackCaller]`, `#[proof(trusted)]`, `#[packed]`, `#[align(16)]`, `#[test]`, `#[ignore]` and `#[shouldPanic]`"));
            continue;
        }
        if matches!(name, "test" | "ignore" | "shouldPanic") {
            if a.is_unsafe {
                emit(a.span.clone(), format!("`{name}` is not unsafe: write `#[{name}]`"));
            }
            // (put on the function together, after all attributes)
            tests.push(a.clone());
            continue;
        }
        if name == "trackCaller" {
            match &mut item {
                Item::Func(f) => track_caller(&a, f, emit),
                _ => emit(a.span.clone(), "`#[trackCaller]` is written before a function or a method: `#[trackCaller] pub i32 fn first(i32[] a) { ... }`".to_string()),
            }
            continue;
        }
        if name == "proof" {
            match &mut item {
                Item::Func(f) => trusted(&a, f, emit),
                _ => emit(a.span.clone(), "`#[proof(trusted)]` is written before a function or a method: `#[proof(trusted)] extern \"C\" i32 fn getTime();`".to_string()),
            }
            continue;
        }
        if name == "align" {
            if a.is_unsafe {
                emit(a.span.clone(), "`align` is not unsafe: write `#[align(16)]`".to_string());
            }
            let n = match &a.value {
                Some(AttrValue::Number(n)) => crate::types::parse_int_literal(n),
                _ => None,
            };
            // The same limit as Rust: 2^29.
            let Some(n) = n.filter(|n| n.is_power_of_two() && *n <= 1 << 29) else {
                emit(a.span.clone(), "write the alignment in bytes, a power of two up to 2^29: `#[align(16)]`".to_string());
                continue;
            };
            match &mut item {
                Item::Struct(StructDecl { align: Some(_), .. }) | Item::Enum(EnumDecl { align: Some(_), .. }) => emit(a.span.clone(), "`align` is written twice".to_string()),
                Item::Struct(StructDecl { align, .. }) | Item::Enum(EnumDecl { align, .. }) => *align = Some((n as u64, a.span.clone())),
                _ => emit(a.span.clone(), "`#[align(...)]` is written before a struct or an enum: `#[align(16)] struct Block { u8[16] bytes; }`".to_string()),
            }
            continue;
        }
        let text = match &a.value {
            Some(AttrValue::Text(s)) => Some(s.clone()),
            Some(AttrValue::Number(n) | AttrValue::Word(n) | AttrValue::Named(_, n) | AttrValue::Is(n)) => Some(n.clone()),
            None => None,
        };
        let written = if name == "section" { format!("section(\"{}\")", text.clone().unwrap_or_else(|| ".name".into())) } else { name.to_string() };
        if name == "packed" {
            if a.is_unsafe {
                emit(a.span.clone(), "`packed` is not unsafe: write `#[packed]`".to_string());
            }
            if a.value.is_some() {
                emit(a.span.clone(), "`packed` takes no value: `#[packed]`".to_string());
            }
            match &mut item {
                Item::Struct(s) if s.packed => emit(a.span.clone(), "`packed` is written twice".to_string()),
                Item::Struct(s) => s.packed = true,
                _ => emit(a.span.clone(), "`#[packed]` is written before a struct: `#[packed] struct Header { u8 kind; u32 size; }`".to_string()),
            }
            continue;
        }
        if name == "panicHandler" {
            if a.is_unsafe {
                emit(a.span.clone(), "`panicHandler` is not unsafe: write `#[panicHandler]`".to_string());
            }
            if a.value.is_some() {
                emit(a.span.clone(), "`panicHandler` takes no value: `#[panicHandler]`".to_string());
            }
            match &mut item {
                Item::Func(f) if !f.c_abi && !f.intrinsic && !f.c_export && f.generics.is_empty() => f.panic_handler = true,
                _ => emit(a.span.clone(), "`#[panicHandler]` is written before a plain function: `#[panicHandler] void fn onPanic(PanicInfo info) { ... }`".to_string()),
            }
            continue;
        }
        if !a.is_unsafe {
            emit(a.span.clone(), format!("`{name}` must be written `#[unsafe({written})]`: it changes what the linker does, which the compiler cannot check (as in Rust)"));
        }
        if seen.iter().any(|s| s == name) {
            emit(a.span.clone(), format!("`{name}` is written twice"));
            continue;
        }
        seen.push(name.to_string());
        match (name, &text) {
            ("export", Some(_)) => {
                emit(a.span.clone(), "`export` takes no value: `#[unsafe(export)]` (C sees the plain name)".to_string());
                continue;
            }
            ("section", _) if !matches!(a.value, Some(AttrValue::Text(_))) => {
                emit(a.span.clone(), "write the section name: `#[unsafe(section(\".iram1\"))]`".to_string());
                continue;
            }
            ("section", Some(v)) if v.is_empty() || v.contains('"') || v.contains('\\') => {
                emit(a.span.clone(), "a section name cannot be empty or contain `\"` or `\\`".to_string());
                continue;
            }
            _ => {}
        }
        match &mut item {
            Item::Func(f) if name == "export" && !f.c_export => {
                emit(
                    a.span.clone(),
                    if f.c_abi {
                        "only a function with a body can be exported; a C function without a body comes from C".to_string()
                    } else {
                        format!("C can call only `extern \"C\"` functions: write `#[unsafe(export)] extern \"C\" ... fn {}(...)`", f.name.0)
                    },
                );
            }
            Item::Func(f) if f.c_abi || f.intrinsic => {
                emit(a.span.clone(), format!("`{name}` needs a function with a body"));
            }
            Item::Func(f) if !f.generics.is_empty() => {
                emit(a.span.clone(), format!("`{name}` cannot be used on a generic function (it has no single machine code)"));
            }
            Item::Func(f) => {
                if name == "export" {
                    f.export = true;
                } else {
                    f.section = text.clone();
                }
            }
            Item::Global(g) if g.kind == GlobalKind::Const => {
                emit(a.span.clone(), format!("`{name}` cannot be used on a `const` (it has no storage); use `static`"));
            }
            Item::Global(g) => {
                if name == "export" {
                    g.export = true;
                } else {
                    g.section = text.clone();
                }
            }
            _ => emit(a.span.clone(), format!("`{name}` can be written only before a function or a `static`")),
        }
    }
    test_attrs(tests, &mut item, emit);
    item
}

/// `#[test]`, `#[ignore]` and `#[shouldPanic]` before a function (see testing.rs).
fn test_attrs(attrs: Vec<Attr>, item: &mut Item, emit: &mut dyn FnMut(Span, String)) {
    let Some(first) = attrs.first() else { return };
    let Item::Func(f) = item else {
        emit(first.span.clone(), format!("`#[{}]` is written before a function: `#[test] void fn addsUp() {{ assertEq(1 + 1, 2); }}`", first.name.0));
        return;
    };
    let Some(test) = attrs.iter().find(|a| a.name.0 == "test") else {
        emit(first.span.clone(), format!("`#[{}]` is for tests: write `#[test]` before the function too", first.name.0));
        return;
    };
    let mut out = TestAttr::default();
    let mut seen: Vec<&str> = Vec::new();
    for a in &attrs {
        let name = a.name.0.as_str();
        if seen.contains(&name) {
            emit(a.span.clone(), format!("`{name}` is written twice"));
            continue;
        }
        seen.push(name);
        match (name, &a.value) {
            ("test", None) => {}
            ("test", _) => emit(a.span.clone(), "`test` takes no value: `#[test]`".to_string()),
            ("ignore", None) => out.ignore = Some(None),
            ("ignore", Some(AttrValue::Is(s))) => out.ignore = Some(Some(s.clone())),
            ("ignore", _) => emit(a.span.clone(), "write `#[ignore]`, or with a reason `#[ignore = \"needs the network\"]`".to_string()),
            (_, None) => out.should_panic = Some(None),
            (_, Some(AttrValue::Named(w, s))) if w == "expected" => out.should_panic = Some(Some(s.clone())),
            _ => emit(a.span.clone(), "write `#[shouldPanic]`, or with a part of the message `#[shouldPanic(expected = \"out of bounds\")]`".to_string()),
        }
    }
    let wrong = if f.c_abi || f.intrinsic || f.c_export {
        Some("a test is a plain Flint function, not an `extern` one")
    } else if !f.generics.is_empty() {
        Some("a test cannot have type parameters: `flint test` would not know which types to use")
    } else if !f.params.is_empty() {
        Some("a test cannot have parameters: `flint test` calls it without values")
    } else if f.is_unsafe {
        Some("a test cannot be `unsafe`; write `unsafe { ... }` around the code inside it that needs it")
    } else if out.should_panic.is_some() && !matches!(&f.ret.0, TypeExpr::Named { name, .. } if name == "void") {
        Some("a test with `#[shouldPanic]` returns nothing: `void fn`")
    } else {
        None
    };
    match wrong {
        Some(msg) => emit(test.span.clone(), msg.to_string()),
        None => f.test = Some(out),
    }
}

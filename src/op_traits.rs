//! Operators of user types through built-in traits (like `Deref` and `Index`):
//!
//! - `Get<T>` (`T fn get(this)`): the place read as a value (`x := c`, `println(c)`, `c > 5`),
//! - `Set<T>` (`void fn set(this, T value)`): `c = 5`,
//! - `AddAssign<T>`, `SubAssign<T>`, `MulAssign<T>`, `DivAssign<T>`, `RemAssign<T>`,
//!   `BitAndAssign<T>`, `BitOrAssign<T>`, `BitXorAssign<T>`, `ShlAssign<T>`, `ShrAssign<T>`
//!   (`void fn addAssign(this, T value)`...): `c += 2`, `c &= m` ...; `c++` / `c--` (statements
//!   only) are `addAssign(1)` / `subAssign(1)` when `T` is an integer,
//! - `OneAccessPerStatement` (no methods): a value of the type may be used only
//!   once in a statement (`c = c + 1` is an error).
//!
//! The methods may take `this` or `mut this`. The checker records the uses
//! (`Info::op_uses`); `lower` rewrites the program to the method calls and it
//! is checked again, so the interpreter and the native compiler only see
//! ordinary method calls. `std::sync::Atomic` is just one type that uses them.

use super::*;
use crate::types::{has_impl, instance_of};

/// What a use of a place with operator traits becomes.
#[derive(Debug, Clone, PartialEq)]
pub enum OpUse {
    /// `a + b`: `a.add(b)` (`own a.add(b)` when it gives a new value of a move type).
    /// The last: the type of a number literal `a` (`(f32)2.0` of `2.0 * v`).
    Binary(String, bool, Option<Type>),
    /// `a == b` of different types: `a.equals(b)`; `true`: `!=`, so `!a.equals(b)`.
    Equals(String, bool),
    /// `-a`, `!a`: `a.neg()`, `a.not()`.
    Unary(String, bool),
    /// Read as a value: `c.get()`.
    Get(String),
    /// `c = v`: `c.set(v)`.
    Set(String),
    /// `c += v`, `c++`...: `c.addAssign(v)` and so on.
    Assign(String),
    /// `v.scale(2.0)` where the type has several impls of a generic trait:
    /// the method of the chosen impl (`scale[f64]`).
    Rename(String),
    /// `text[a..b]` on a type with `impl Index<Range>`: `text[Range { start = a, end = b + 1 }]`.
    RangeIndex,
    /// `$` inside `x[...]` of a type with an indexer: `x.len() - 1`.
    LenDollar,
    /// `foreach (x in it)` over an `Iterator` (`true`: through `Iterable::iter()`),
    /// recorded under `iter_key` of the expression after `in`; see `iter_loop`.
    IterLoop(bool, bool),
    /// `*next() += 1` (recorded under the target): see `assign_once`.
    Once(Held),
    /// `r := &count();` (recorded under `&count()`): see `keep_temp`.
    /// `true`: the value is given to it with `own`.
    KeepTemp(bool),
    /// `&a` (or a borrow `r` of `a`) where `&T[]` is expected: `&a[0..$]`
    /// (`&(*r)[0..$]`); `true`: `&mut`.
    AsSlice(bool),
    /// A slice `s` where `&T[]` is expected: `&s[0..$]`, the same slice.
    SameSlice,
    /// `this` of a method with `&this` where a `&T` is expected: `&this` (`true`: `&mut this`).
    ThisRef(bool),
    /// `5` of `&5`, `MAX` of `&MAX` (recorded under the value): the value is
    /// stored once for the whole program, in a hidden `static` of this type.
    Promote(Type),
    /// `x := T::ORIGIN;`: `own` before the call of the function of the constant.
    OwnConst,
}

/// `const`s declared inside functions that a kept value (`Promote`) uses, by the
/// span of their name: each gets a hidden global `const` of this type.
pub type KeptConsts = HashMap<(usize, usize), Type>;

/// The hidden `static` of a value lent with `&5`.
fn promoted(value: Spanned<Expr>, ty: Type) -> GlobalDecl {
    let moved = !ty.is_copy();
    let ty = crate::types::type_expr(ty, &value.1);
    let name = (format!("__p{}_{}", value.1.start, value.1.end), value.1.clone());
    // `const &P A = &make();`: the hidden global keeps the new value.
    let value = match value {
        (e @ (Expr::Call(..) | Expr::MethodCall { .. }), at) if moved => (Expr::Own(Box::new((e, at.clone()))), at),
        v => v,
    };
    GlobalDecl { kind: GlobalKind::Static, ty, name, value: Some(value), bad: None, export: false, section: None }
}

/// Puts the hidden globals in for the names of the `const`s of a function (the
/// forms that `const_names` in `ref_check` lets through).
fn global_names(e: &mut Spanned<Expr>, names: &[(String, String)]) {
    match &mut e.0 {
        Expr::Var(n) => {
            if let Some((_, global)) = names.iter().rev().find(|(name, _)| name == n) {
                *n = global.clone();
            }
        }
        Expr::Unary(_, x) | Expr::Cast { inner: x, .. } | Expr::Field { base: x, .. } | Expr::Own(x) => global_names(x, names),
        Expr::Binary(l, _, r) | Expr::Index { base: l, index: r } => {
            global_names(l, names);
            global_names(r, names);
        }
        Expr::Ternary(a, b, c) => [a, b, c].into_iter().for_each(|x| global_names(x, names)),
        Expr::Array(items) | Expr::Tuple(items) | Expr::Call(_, items) => items.iter_mut().for_each(|x| global_names(x, names)),
        Expr::ArrayRepeat { value, counts } => {
            global_names(value, names);
            counts.iter_mut().for_each(|x| global_names(x, names));
        }
        Expr::StructLit { fields, .. } | Expr::Variant { args: VariantArgs::Named(fields), .. } => fields.iter_mut().for_each(|(_, x)| global_names(x, names)),
        Expr::Variant { args: VariantArgs::Tuple(items, _), .. } => items.iter_mut().for_each(|x| global_names(x, names)),
        // An operator of a trait, already lowered to its method.
        Expr::MethodCall { recv, args, .. } => {
            global_names(recv, names);
            args.iter_mut().for_each(|x| global_names(x, names));
        }
        _ => {}
    }
}

/// `&a[0..$]` for `&a`, `&(*r)[0..$]` for a borrow `r`.
pub fn this_ref(e: Spanned<Expr>, mutable: bool) -> Spanned<Expr> {
    let span = e.1.start..e.1.end + 35;
    (Expr::AddrOf { mutable, raw: false, inner: Box::new(e) }, span)
}

fn as_slice(e: Spanned<Expr>, mutable: bool) -> Spanned<Expr> {
    let span = e.1.clone();
    let at = |k: usize| span.end..span.end + k;
    let base = match e.0 {
        Expr::AddrOf { inner, raw: false, .. } => inner,
        x => Box::new((Expr::Deref(Box::new((x, span.clone()))), span.start..span.end + 30)),
    };
    let slice = Expr::Slice {
        base,
        lo: Box::new((Expr::Int("0".to_string()), at(31))),
        hi: Box::new((Expr::Dollar, at(32))),
        inclusive: true,
        mutable,
    };
    (Expr::AddrOf { mutable, raw: false, inner: Box::new((slice, span.start..span.end + 33)) }, span.start..span.end + 34)
}

/// The key of `OpUse::IterLoop`: the span of the expression after `in` turned
/// around, so it never meets the key of the expression itself.
/// `a..b` / `a..<b` of `foreach (x in a..b)` as the range value
/// (`RangeInclusive { start, end }` / `Range { start, end }`).
pub fn range_items(lo: &Spanned<Expr>, hi: &Spanned<Expr>, inclusive: bool) -> Spanned<Expr> {
    let at = lo.1.start..hi.1.end;
    let kind = if inclusive { "RangeInclusive" } else { "Range" };
    let fields = vec![(("start".to_string(), at.start..at.start), lo.clone()), (("end".to_string(), at.end..at.end), hi.clone())];
    (Expr::StructLit { name: (format!("std::core::{kind}"), at.start..at.start), targs: Vec::new(), fields }, at)
}

pub fn iter_key(e: &Span) -> (usize, usize) {
    (e.end, e.start)
}

/// `foreach (x in it) { body }` over an `Iterator`, as Flint without `foreach`:
///
/// ```text
/// {
///     mut it := own it;              // `mut it` with `foreach (x in mut it)`; `own it.iter()` through `Iterable`
///     while (true) {
///         match (it.next()) { Some(x) => { body } None => { break; } }
///     }
/// }
/// ```
///
/// `copy` is set when the iterator is a copy value (no `own`). The parts the
/// loop adds get spans just after the expression, so facts kept by span stay apart.
pub fn iter_loop(var: &Spanned<String>, iter: &Spanned<Expr>, body: &Block, via_iter: bool, copy: bool, span: &Span) -> Stmt {
    let e = iter.1.end;
    let at = |k: usize| e..e + k;
    let name = format!("__it{}", iter.1.start);
    let mut value = iter.clone();
    let borrowed = matches!(value.0, Expr::MutRef(_) | Expr::MutOf(_)) && !via_iter;
    // `foreach (i in Range<u8> { ... })`: a struct literal is kept in a variable first,
    // so `iter()` is called on a place.
    let mut first = Vec::new();
    if via_iter && matches!(value.0, Expr::StructLit { .. }) {
        let tmp = format!("__rg{}", iter.1.start);
        first.push((Stmt::Let { mutable: false, ty: None, name: (tmp.clone(), at(13)), value: value.clone(), colon_eq_with_type: None }, at(14)));
        value = (Expr::Var(tmp), at(15));
    }
    if via_iter {
        value = (
            Expr::MethodCall { recv: Box::new(value), method: ("iter".to_string(), at(11)), args: Vec::new(), targs: Vec::new(), path: false, of: None },
            iter.1.start..e + 11,
        );
    }
    // `try f()` is already a new value (it takes no `own`)
    // `x.iter()` always gives a new value; otherwise a copy iterator is copied.
    if via_iter || (!borrowed && !copy && !matches!(value.0, Expr::Own(_) | Expr::Try(_))) {
        value = (Expr::Own(Box::new(value)), iter.1.start..e + 12);
    }
    let next = (
        Expr::MethodCall { recv: Box::new((Expr::Var(name.clone()), at(4))), method: ("next".to_string(), at(5)), args: Vec::new(), targs: Vec::new(), path: false, of: None },
        at(3),
    );
    let arms = vec![
        MatchArm::new(("Some".to_string(), var.1.clone()), PatBinds::Tuple(vec![var.clone()]), body.clone()),
        MatchArm::new(("None".to_string(), at(10)), PatBinds::None, vec![(Stmt::Break, at(9))]),
    ];
    let looped = Stmt::While { cond: (Expr::Bool(true), at(2)), body: vec![(Stmt::Match { value: next, arms }, at(8))] };
    let decl = Stmt::Let { mutable: !borrowed, ty: None, name: (name, at(1)), value, colon_eq_with_type: None };
    let _ = span;
    first.push((decl, at(6)));
    first.push((looped, at(7)));
    Stmt::Block(first)
}

/// The traits that make a place of the type act on its own.
const OP_TRAITS: [&str; 12] = [
    "std::core::Get", "std::core::Set", "std::core::AddAssign", "std::core::SubAssign", "std::core::MulAssign", "std::core::DivAssign", "std::core::RemAssign", "std::core::BitAndAssign", "std::core::BitOrAssign", "std::core::BitXorAssign", "std::core::ShlAssign", "std::core::ShrAssign",
];

/// `Set<T>` and the `...Assign<T>` traits: (trait, method).
pub(super) const VALUE_TRAITS: [(&str, &str); 12] = [
    ("std::core::Get", "get"),
    ("std::core::Set", "set"),
    ("std::core::AddAssign", "addAssign"),
    ("std::core::SubAssign", "subAssign"),
    ("std::core::MulAssign", "mulAssign"),
    ("std::core::DivAssign", "divAssign"),
    ("std::core::RemAssign", "remAssign"),
    ("std::core::BitAndAssign", "bitAndAssign"),
    ("std::core::BitOrAssign", "bitOrAssign"),
    ("std::core::BitXorAssign", "bitXorAssign"),
    ("std::core::ShlAssign", "shlAssign"),
    ("std::core::ShrAssign", "shrAssign"),
];

pub(super) const ONE_ACCESS: &str = "std::core::OneAccessPerStatement";

/// The traits of the plain operators: (trait, method, operator); `a + b` is `a.add(b)`.
pub(super) const BINARY_TRAITS: [(&str, &str, &str); 10] = [
    ("std::core::Add", "add", "+"),
    ("std::core::Sub", "sub", "-"),
    ("std::core::Mul", "mul", "*"),
    ("std::core::Div", "div", "/"),
    ("std::core::Rem", "rem", "%"),
    ("std::core::BitAnd", "bitAnd", "&"),
    ("std::core::BitOr", "bitOr", "|"),
    ("std::core::BitXor", "bitXor", "^"),
    ("std::core::Shl", "shl", "<<"),
    ("std::core::Shr", "shr", ">>"),
];

/// `-a` is `a.neg()`, `!a` is `a.not()`.
pub(super) const UNARY_TRAITS: [(&str, &str, &str); 2] = [("std::core::Neg", "neg", "-"), ("std::core::Not", "not", "!")];

/// The trait of a binary operator (none for comparisons and `&&` / `||`).
fn binary_trait(op: BinOp) -> Option<(&'static str, &'static str, &'static str)> {
    let name = match op {
        BinOp::Add => "std::core::Add",
        BinOp::Sub => "std::core::Sub",
        BinOp::Mul => "std::core::Mul",
        BinOp::Div => "std::core::Div",
        BinOp::Rem => "std::core::Rem",
        BinOp::BitAnd => "std::core::BitAnd",
        BinOp::BitOr => "std::core::BitOr",
        BinOp::BitXor => "std::core::BitXor",
        BinOp::Shl => "std::core::Shl",
        BinOp::Shr => "std::core::Shr",
        _ => return None,
    };
    BINARY_TRAITS.iter().find(|t| t.0 == name).copied()
}

/// Parameters only the trait's arguments of an `impl` use, and their values in one call.
type OwnArgs = (Vec<(String, super::generics::GP)>, super::generics::Env);

impl Checker<'_> {
    /// The signature of method `name` of type `t` (with its type arguments), without checking anything.
    fn op_sig(&mut self, t: Type, name: &str) -> Option<MethodSig> {
        let (template, args) = match t {
            Type::Tuple(_) | Type::Result(_) => self.method_at(t, name)?,
            Type::Struct(sid) => (type_key(t)?, instance_of(sid).map(|i| i.1).unwrap_or_default()),
            _ => (type_key(t)?, Vec::new()),
        };
        let sig = self.methods.get(&(template, name.to_string())).cloned()?;
        let Some(&i) = self.method_impl.get(&(template, name.to_string())) else { return Some(sig) };
        let Some(Some(info)) = self.impl_infos.get(i).cloned() else { return Some(sig) };
        if info.params.is_empty() {
            return Some(sig);
        }
        let env = Self::env_of(&info.params, &args);
        Some(MethodSig {
            receiver: sig.receiver,
            params: sig.params.iter().map(|p| self.subst_ty(*p, &env)).collect(),
            ret: self.subst_ty(sig.ret, &env),
        })
    }

    /// The signature of the method an operator calls, with the parameters only the trait's
    /// arguments use (`impl<T> Add<G<T>> for A`) found from the right side; also their values.
    fn own_args_sig(&mut self, t: Type, name: &str, sig: MethodSig, arg: &Spanned<Expr>, span: &Span) -> Option<(MethodSig, Option<OwnArgs>)> {
        let Some(gp) = self.method_key(t, name).and_then(|k| self.method_generics.get(&(k, name.to_string())).map(|g| g.0.clone())) else {
            return Some((sig, None));
        };
        let args = std::slice::from_ref(arg);
        let what = format!("`{}`", crate::ast::base_method_name(name));
        let mut env = self.infer_generic_env(&gp, &sig.params, sig.ret, args, span, None, &what, name)?;
        self.refine_literal_args(t, name, args, &sig.params, &mut env);
        self.check_outer_bounds(t, name, &env, span);
        let sig = MethodSig {
            receiver: sig.receiver,
            params: sig.params.iter().map(|p| self.subst_ty(*p, &env)).collect(),
            ret: self.subst_ty(sig.ret, &env),
        };
        Some((sig, Some((gp, env))))
    }

    /// `a == b` through `impl Equatable<B> for A` (see `equals_of`): the parameters
    /// only the trait's arguments use get their values for the call at `at`.
    pub(super) fn note_equals(&mut self, a: Type, name: &str, r: &Spanned<Expr>, span: &Span, at: &Span) {
        let Some(sig) = self.op_sig(a, name) else { return };
        if let Some((_, Some((gp, env)))) = self.own_args_sig(a, name, sig, r, span) {
            self.note_generic_call(&gp, &env, at);
        }
    }

    /// The method an operator calls: a type may have its trait once for each
    /// trait argument (`add[Vec2]`, `add[f64]`); the one that takes `arg` is chosen.
    fn op_name(&mut self, t: Type, method: &str, arg: Option<&Spanned<Expr>>, span: &Span) -> String {
        let args: Vec<Spanned<Expr>> = arg.into_iter().cloned().collect();
        self.choose_variant(t, &(method.to_string(), span.clone()), &args).unwrap_or_else(|| method.to_string())
    }

    /// The `T` of `Get<T>` (what `get` gives) or of another value trait (what its
    /// method takes), with the method of the impl that fits `arg`.
    fn op_value(&mut self, t: Type, tr: &str, arg: Option<&Spanned<Expr>>, span: &Span) -> Option<(Type, String)> {
        if !has_impl(t, tr) {
            return None;
        }
        let method = VALUE_TRAITS.iter().find(|(n, _)| *n == tr)?.1;
        let name = self.op_name(t, method, arg, span);
        let mut sig = self.op_sig(t, &name)?;
        if let Some(arg) = arg {
            sig = self.own_args_sig(t, &name, sig, arg, span)?.0;
        }
        let v = if tr == "std::core::Get" { sig.ret.base } else { sig.params.first()?.base };
        (v != Type::Unknown).then_some((v, name))
    }

    /// The type of a place written as an expression, as declared.
    fn raw_place_type(&mut self, e: &Spanned<Expr>) -> Ty {
        let sugar = std::mem::replace(&mut self.op_sugar, false);
        let quiet = std::mem::replace(&mut self.peek_quiet, true);
        let callee = std::mem::take(&mut self.in_callee);
        let t = self.peek_type(e);
        self.in_callee = callee;
        self.peek_quiet = quiet;
        self.op_sugar = sugar;
        t
    }

    /// A place (variable, field, element) whose type has one of the operator traits.
    fn op_place(&mut self, e: &Spanned<Expr>) -> Option<Type> {
        if !self.op_sugar || !matches!(e.0, Expr::Var(_) | Expr::Field { .. } | Expr::Index { .. }) || self.op_recvs.contains(&(e.1.start, e.1.end)) {
            return None;
        }
        // Only variables (not functions, types...) hold values.
        let root = expr_root(&e.0)?;
        self.lookup(root)?;
        let t = self.raw_place_type(e).base;
        let any = || OP_TRAITS.iter().any(|tr| has_impl(t, tr)) || BINARY_TRAITS.iter().any(|tr| has_impl(t, tr.0));
        (matches!(t, Type::Struct(_) | Type::Enum(_) | Type::Tuple(_) | Type::Result(_)) && any()).then_some(t)
    }

    /// Checks the place itself (as the receiver of the method it becomes).
    fn check_op_target(&mut self, e: &Spanned<Expr>, t: Type) {
        let sugar = std::mem::replace(&mut self.op_sugar, false);
        self.check_expr(e, Some(Ty::value(t)), Ctx::Read);
        self.take_origins();
        self.op_sugar = sugar;
    }

    /// `x := c`, `println(c)`, `c > 5` on a type with `Get<T>`: `c.get()`.
    pub(super) fn op_get(&mut self, e: &Spanned<Expr>, expected: Option<Ty>) -> Option<Ty> {
        let t = self.op_place(e)?;
        if expected.is_some_and(|x| x.base == t || matches!(x.base, Type::Param(_))) {
            return None;
        }
        let (v, name) = self.op_value(t, "std::core::Get", None, &e.1)?;
        self.check_op_target(e, t);
        self.op_uses.insert((e.1.start, e.1.end), OpUse::Get(name));
        Some(Ty::value(v))
    }

    /// `c = 5;`, `c += 2;` and `c++;` on a type with `Set<T>` / `AddAssign<T>`...
    /// `None`: not such a statement.
    pub(super) fn op_stmt(&mut self, stmt: &Stmt, span: &Span) -> Option<bool> {
        if !self.op_sugar {
            return None;
        }
        let (target, value) = match stmt {
            Stmt::Expr(e) => {
                if matches!(e.0, Expr::IncDec { .. }) {
                    self.incdec_stmt = Some(e.1.clone());
                }
                return None;
            }
            Stmt::Assign { target, value } => (target, value),
            _ => return None,
        };
        // `c = own X::new(0);` puts in a whole new value.
        if matches!(value.0, Expr::Own(_)) {
            return None;
        }
        let te = target.to_expr();
        let t = self.op_place(&te)?;
        let key = (te.1.start, te.1.end);
        match &value.0 {
            // `c += v` (the parser makes it `c = c + v` with the same span for both `c`).
            Expr::Binary(l, op, r) if l.1 == te.1 => {
                let (tr, sym) = match op {
                    BinOp::Add => ("std::core::AddAssign", "+="),
                    BinOp::Sub => ("std::core::SubAssign", "-="),
                    BinOp::Mul => ("std::core::MulAssign", "*="),
                    BinOp::Div => ("std::core::DivAssign", "/="),
                    BinOp::BitAnd => ("std::core::BitAndAssign", "&="),
                    BinOp::BitOr => ("std::core::BitOrAssign", "|="),
                    BinOp::BitXor => ("std::core::BitXorAssign", "^="),
                    BinOp::Shl => ("std::core::ShlAssign", "<<="),
                    BinOp::Shr => ("std::core::ShrAssign", ">>="),
                    _ => ("std::core::RemAssign", "%="),
                };
                let Some((v, name)) = self.op_value(t, tr, Some(r), span) else {
                    let tn = self.base_type_name(t);
                    self.check_op_target(&te, t);
                    let plain = &tr[..tr.len() - "Assign".len()];
                    let help = if has_impl(t, plain) {
                        format!("`{tn}` has `{plain}`, which gives a new value: write `{0} = {0} {1} ...;`, or add `impl {tr}<T> for {tn} {{ void fn {2}(mut this, T value) {{ ... }} }}`", place_string(target), &sym[..sym.len() - 1], method_of(tr))
                    } else {
                        format!("add `impl {tr}<T> for {tn} {{ void fn {}(this, T value) {{ ... }} }}`", method_of(tr))
                    };
                    self.err(span, format!("`{sym}` needs `{tr}` on `{t}`"))
                        .label(format!("`{tn}` does not implement `{tr}`"))
                        .help(help);
                    self.check_expr(r, None, Ctx::Read);
                    self.take_origins();
                    return Some(false);
                };
                self.check_op_target(&te, t);
                self.check_expr_expect(r, Ty::value(v), Ctx::Read);
                self.take_origins();
                self.op_uses.insert(key, OpUse::Assign(name));
            }
            _ => {
                if !has_impl(t, "std::core::Set") {
                    return None;
                }
                // `c = d` of the same type: an ordinary assignment.
                if self.raw_place_type(value).base == t {
                    return None;
                }
                let Some((v, name)) = self.op_value(t, "std::core::Set", Some(value), span) else { return None };
                self.check_op_target(&te, t);
                self.check_expr_expect(value, Ty::value(v), Ctx::Read);
                self.take_origins();
                self.op_uses.insert(key, OpUse::Set(name));
            }
        }
        Some(false)
    }

    /// `a + b` where `a` is a struct or an enum: its `Add<T>` (`a.add(b)`). `None`: not such a use.
    pub(super) fn op_binary(&mut self, lt: Ty, op: BinOp, l: &Spanned<Expr>, r: &Spanned<Expr>, span: &Span) -> Option<Type> {
        let t = lt.base;
        if !self.op_sugar || !matches!(t, Type::Struct(_) | Type::Enum(_) | Type::Tuple(_) | Type::Result(_)) {
            return None;
        }
        let (tr, method, sym) = binary_trait(op)?;
        if matches!(t, Type::Tuple(_) | Type::Result(_)) && !has_impl(t, tr) {
            return None;
        }
        // Joining texts with `+` is still built in (to be moved to an `impl Add` in std).
        if op == BinOp::Add && self.is_text(t) && !has_impl(t, tr) {
            return None;
        }
        let tn = self.base_type_name(t);
        if !has_impl(t, tr) {
            self.check_expr(r, None, Ctx::Read);
            self.err(span, format!("`{sym}` needs `{tr}` on `{t}`"))
                .label(format!("`{tn}` does not implement `{tr}`"))
                .help(format!("add `impl {tr}<T> for {tn} {{ R fn {method}(this, T other) {{ ... }} }}`"));
            return Some(Type::Unknown);
        }
        self.op_call(t, method, l, r, span, true)
    }

    /// `l + r` as the call `l.add(r)` of the type `t` of `l`: what it gives.
    fn op_call(&mut self, t: Type, method: &str, l: &Spanned<Expr>, r: &Spanned<Expr>, span: &Span, check: bool) -> Option<Type> {
        let name = self.op_name(t, method, Some(r), span);
        let sig = self.op_sig(t, &name)?;
        let Some((sig, own)) = self.own_args_sig(t, &name, sig, r, span) else {
            if check {
                self.check_expr(r, None, Ctx::Read);
            }
            return Some(Type::Unknown);
        };
        let want = sig.params.first()?.base;
        if check {
            self.check_expr_expect(r, Ty::value(want), Ctx::Read);
        }
        let ret = sig.ret.base;
        let moves = !Ty::value(ret).is_copy();
        if let Some((gp, env)) = own {
            // (the span of the call, see `lower`)
            let at = if moves { l.1.end..r.1.start } else { span.clone() };
            self.note_generic_call(&gp, &env, &at);
        }
        self.op_uses.insert((span.start, span.end), OpUse::Binary(name, moves, (!check && super::is_untyped_literal(&l.0)).then_some(t)));
        Some(ret)
    }

    /// `2.0 * v` with `impl Mul<Vec2> for f32`: a built-in type on the left, whose
    /// own operator does not take the type on the right. A number literal on the left
    /// takes the type that has such an impl, like in Rust.
    pub(super) fn op_builtin(&mut self, lt: Type, rt: Type, op: BinOp, l: &Spanned<Expr>, r: &Spanned<Expr>, span: &Span) -> Option<Type> {
        if !self.op_sugar || lt == rt || !crate::types::IMPL_BUILTINS.contains(&lt) || rt == Type::Unknown {
            return None;
        }
        let (tr, method, _) = binary_trait(op)?;
        let takes = |c: &mut Self, t: Type| {
            let have = c.trait_args_of(t, tr);
            !crate::types::builtin_op_trait_args(t, tr).iter().any(|h| h.as_slice() == [rt]) && have.iter().any(|h| c.fit_args(h, &[rt]).is_some())
        };
        let mut t = lt;
        if !takes(self, t) {
            if !super::is_untyped_literal(&l.0) {
                return None;
            }
            let fits: Vec<Type> = crate::types::IMPL_BUILTINS.into_iter().filter(|x| x.is_float() && lt.is_float() || x.is_int() && lt.is_int()).filter(|x| takes(self, *x)).collect();
            let [only] = fits.as_slice() else { return None };
            t = *only;
            self.check_expr(l, Some(Ty::value(t)), Ctx::Read);
        }
        self.op_call(t, method, l, r, span, false)
    }

    /// `-a` / `!a` where `a` is a struct or an enum: its `Neg` / `Not` (`a.neg()`).
    pub(super) fn op_unary(&mut self, t: Type, not: bool, span: &Span) -> Option<Type> {
        if !self.op_sugar || !matches!(t, Type::Struct(_) | Type::Enum(_) | Type::Tuple(_) | Type::Result(_)) {
            return None;
        }
        let (tr, method, sym) = UNARY_TRAITS[not as usize];
        if matches!(t, Type::Result(_)) && !has_impl(t, tr) {
            return None;
        }
        let tn = self.base_type_name(t);
        if !has_impl(t, tr) {
            self.err(span, format!("`{sym}` needs `{tr}` on `{t}`"))
                .label(format!("`{tn}` does not implement `{tr}`"))
                .help(format!("add `impl {tr} for {tn} {{ R fn {method}(this) {{ ... }} }}`"));
            return Some(Type::Unknown);
        }
        let name = self.op_name(t, method, None, span);
        let ret = self.op_sig(t, &name)?.ret.base;
        self.op_uses.insert((span.start, span.end), OpUse::Unary(name, !Ty::value(ret).is_copy()));
        Some(ret)
    }

    /// `c++` / `c--` on a type with `AddAssign<T>` / `SubAssign<T>` of an integer `T`.
    pub(super) fn op_inc_dec(&mut self, place: &Place, increment: bool, span: &Span) -> Option<Type> {
        let te = place.to_expr();
        let t = self.op_place(&te)?;
        let tr = if increment { "std::core::AddAssign" } else { "std::core::SubAssign" };
        let op = if increment { "++" } else { "--" };
        self.check_op_target(&te, t);
        let tn = self.base_type_name(t);
        // `c++` adds one: the impl that takes an integer.
        let one = (Expr::Int("1".to_string()), span.clone());
        let Some((v, name)) = self.op_value(t, tr, Some(&one), span) else {
            self.err(span, format!("`{op}` needs `{tr}` on `{t}`"))
                .label(format!("`{tn}` does not implement `{tr}`"));
            return Some(Type::Unknown);
        };
        if !v.is_int() {
            self.err(span, format!("`{op}` needs `{tr}` of an integer, but `{tn}` has `{tr}<{v}>`"))
                .help(format!("write `{} 1;` with a value of type `{v}`", if increment { "+=" } else { "-=" }));
            return Some(Type::Unknown);
        }
        if !self.incdec_stmt.take().is_some_and(|s| s == *span) {
            self.err(span, format!("`{op}` on `{t}` has no value"))
                .label(format!("it calls `{}`, which gives nothing back", method_of(tr)))
                .help(format!("use it as a statement of its own: `{}{op};`", place_string(place)));
            return Some(Type::Unknown);
        }
        self.op_uses.insert((span.start, span.end), OpUse::Assign(name));
        Some(Type::Void)
    }

    /// A use of a place whose type has `OneAccessPerStatement`.
    pub(super) fn note_one_access(&mut self, e: &Spanned<Expr>, t: Type) {
        if !matches!(t, Type::Struct(_) | Type::Enum(_)) || !has_impl(t, ONE_ACCESS) {
            return;
        }
        let Some(text) = place_text(&e.0) else { return };
        if !self.one_access.iter().any(|(_, s)| *s == e.1) {
            self.one_access.push((text, e.1.clone()));
        }
    }

    /// The end of a statement: a value with `OneAccessPerStatement` used twice is an error.
    pub(super) fn check_one_access(&mut self) {
        let uses = std::mem::take(&mut self.one_access);
        for (i, (text, span)) in uses.iter().enumerate() {
            let Some((_, first)) = uses[..i].iter().find(|(t, _)| t == text) else { continue };
            let first = first.clone();
            self.err(span, format!("`{text}` is used twice in one statement"))
                .label(format!("its type has `{ONE_ACCESS}`"))
                .note(first, "first used here")
                .help(format!("each use is a separate operation; read it into a variable first (`v := {text};`) or change it in one step (`{text} += 1;`)"));
            break;
        }
    }
}

impl Checker<'_> {
    /// `impl Get<T> for X { T fn get(this) {...} }`, `impl Set<T> for X { void fn set(this, T value) {...} }`...
    pub(super) fn check_op_impl(&mut self, imp: &ImplBlock, tr: &str, info: &ImplInfo, trspan: &Span) {
        let target = &imp.target.0;
        if tr == ONE_ACCESS {
            if let Some(m) = imp.methods.first() {
                self.err(&m.func.name.1, format!("`{ONE_ACCESS}` has no methods"))
                    .help(format!("write just `impl {ONE_ACCESS} for {target} {{ }}`"));
            }
            return;
        }
        if let Some(&(_, name, _)) = BINARY_TRAITS.iter().chain(UNARY_TRAITS.iter()).find(|t| t.0 == tr) {
            return self.check_operator_impl(imp, tr, name, info, trspan);
        }
        let name = method_of(tr);
        let mangled = crate::ast::variant_name(name, &imp.trait_args);
        let vt = imp.trait_args.first().map(|a| type_expr_text(&a.0)).unwrap_or_default();
        let shown = if tr == "std::core::Get" { format!("{vt} fn get(this)") } else { format!("void fn {name}(this, {vt} value)") };
        for m in &imp.methods {
            if m.func.name.0 != mangled {
                self.err(&m.func.name.1, format!("`{}` is not a method of trait `{tr}`", crate::ast::base_method_name(&m.func.name.0)))
                    .help(format!("`{tr}` has only `{shown}`; put other methods into a separate `impl {target} {{ ... }}`"));
            }
        }
        let Some(m) = imp.methods.iter().find(|m| m.func.name.0 == mangled) else {
            self.err(trspan, format!("`impl {tr}<{vt}> for {target}` is missing the method `{name}`"))
                .help(format!("add `{shown} {{ ... }}`"));
            return;
        };
        let Some(have) = self.methods.get(&(info.template, mangled.clone())).cloned() else { return };
        let want = imp.trait_args.first().and_then(|a| {
            self.generic_scope.push(info.scope.clone());
            let t = self.resolve_type(a, false, false);
            self.generic_scope.pop();
            t
        });
        let same = |t: Type| want.is_none_or(|w| w.base.to_string() == t.to_string());
        let ok = if tr == "std::core::Get" {
            have.receiver == Some(Mode::Read) && have.params.is_empty() && have.ret.reference == RefKind::None && have.ret.base.is_copy() && same(have.ret.base)
        } else {
            matches!(have.receiver, Some(Mode::Read | Mode::Mut))
                && have.params.len() == 1
                && have.params[0].reference == RefKind::None
                && same(have.params[0].base)
                && have.ret.base == Type::Void
        };
        if !ok {
            self.err(&m.func.name.1, format!("method `{name}` does not match trait `{tr}<{vt}>`"))
                .label(format!("it must be `{shown}`"))
                .help(if tr == "std::core::Get" {
                    "it takes only `this` and gives a copy of the value (a `Copy` type)".to_string()
                } else {
                    format!("it takes `this` or `mut this` and the value, and gives nothing back: `void fn {name}(mut this, {vt} value)`")
                });
        }
    }
}

impl Checker<'_> {
    /// `impl Add<T> for X { R fn add(this, T other) {...} }`, `impl Neg for X { R fn neg(this) {...} }`:
    /// `R` is what the operator gives (a copy type, or `own R` for a new value of a move type).
    fn check_operator_impl(&mut self, imp: &ImplBlock, tr: &str, name: &str, info: &ImplInfo, trspan: &Span) {
        let target = &imp.target.0;
        let unary = UNARY_TRAITS.iter().any(|t| t.0 == tr);
        let vt = imp.trait_args.first().map(|a| type_expr_text(&a.0)).unwrap_or_default();
        let shown = if unary { format!("R fn {name}(this)") } else { format!("R fn {name}(this, {vt} other)") };
        let full = if unary { tr.to_string() } else { format!("{tr}<{vt}>") };
        let mangled = crate::ast::variant_name(name, &imp.trait_args);
        for m in &imp.methods {
            if m.func.name.0 != mangled {
                self.err(&m.func.name.1, format!("`{}` is not a method of trait `{tr}`", crate::ast::base_method_name(&m.func.name.0)))
                    .help(format!("`{tr}` has only `{shown}`; put other methods into a separate `impl {target} {{ ... }}`"));
            }
        }
        let Some(m) = imp.methods.iter().find(|m| m.func.name.0 == mangled) else {
            self.err(trspan, format!("`impl {full} for {target}` is missing the method `{name}`"))
                .help(format!("add `{shown} {{ ... }}`"));
            return;
        };
        let Some(have) = self.methods.get(&(info.template, mangled.clone())).cloned() else { return };
        let want = imp.trait_args.first().and_then(|a| {
            self.generic_scope.push(info.scope.clone());
            let t = self.resolve_type(a, false, false);
            self.generic_scope.pop();
            t
        });
        let same = |t: Type| want.is_none_or(|w| w.base.to_string() == t.to_string());
        // A read parameter: copy types come as a value, others as a shared borrow.
        let read = |p: &Ty| match p.reference {
            RefKind::Shared => true,
            RefKind::None => p.is_copy(),
            RefKind::Mut => false,
        };
        let params_ok = if unary { have.params.is_empty() } else { have.params.len() == 1 && read(&have.params[0]) && same(have.params[0].base) };
        let ok = have.receiver == Some(Mode::Read) && params_ok && have.ret.reference == RefKind::None && have.ret.base != Type::Void;
        if !ok {
            self.err(&m.func.name.1, format!("method `{name}` does not match trait `{full}`"))
                .label(format!("it must be `{shown}`"))
                .help(format!(
                    "it reads `this`{} and gives a new value: a copy type (`{target} fn {name}(...)` for a `copy struct`) or `own {target} fn {name}(...)`",
                    if unary { String::new() } else { format!(" and a `{vt}`") }
                ));
        }
    }
}

fn method_of(tr: &str) -> &'static str {
    VALUE_TRAITS.iter().find(|(n, _)| *n == tr).map(|(_, m)| *m).unwrap_or("addAssign")
}

/// What the call in `*next() += 1` gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// A pointer or a borrow `&mut T`: `__d := next();`.
    Pointer,
    /// A new value that is opened with `Deref` (a guard, a `Box`), cleaned up after
    /// the change: `mut __d := own next();` (`true`: a `copy` type, without `own`).
    Value(bool),
    /// A place with such a value (`mut Box<T> fn`): `__d := &mut *next();`.
    Place,
}

/// `*next() += 1;`: `{ __d := next(); *__d = *__d + 1; }`, so that the call runs once.
pub fn assign_once(target: &Spanned<Expr>, value: &Spanned<Expr>, held: Held) -> Stmt {
    fn root(e: &mut Expr) -> Option<&mut Spanned<Expr>> {
        match e {
            Expr::Deref(p) => Some(p),
            Expr::Field { base, .. } | Expr::Index { base, .. } => root(&mut base.0),
            _ => None,
        }
    }
    let end = target.1.end;
    let at = |k: usize| end..end + k;
    let name = format!("__d{}", target.1.start);
    let (mut target, mut value) = (target.clone(), value.clone());
    let mut place = (Expr::Undefined, 0..0);
    if let Some(p) = root(&mut target.0) {
        place = std::mem::replace(p, (Expr::Var(name.clone()), at(21)));
    }
    target.1 = at(25);
    if let Expr::Binary(l, ..) = &mut value.0 {
        l.1 = at(25);
        if let Some(p) = root(&mut l.0) {
            *p = (Expr::Var(name.clone()), at(21));
        }
    }
    let around = place.1.clone();
    match held {
        Held::Pointer | Held::Value(true) => {}
        Held::Value(false) => place = (Expr::Own(Box::new(place)), at(26)),
        Held::Place => {
            let open = (Expr::Deref(Box::new(place)), around);
            place = (Expr::AddrOf { mutable: true, inner: Box::new(open), raw: false }, at(26));
        }
    }
    let mutable = matches!(held, Held::Value(_));
    let decl = Stmt::Let { mutable, ty: None, name: (name, at(22)), value: place, colon_eq_with_type: None };
    Stmt::Block(vec![(decl, at(23)), (Stmt::DerefAssign { target, value }, at(24))])
}

/// `r := &count();`: `__t := count(); r := &__t;`, so that the value lives as long
/// as `r` (Rust's temporary lifetime extension).
pub fn keep_temp(s: &Stmt, span: &Span, own: bool) -> Vec<Spanned<Stmt>> {
    let Stmt::Let { ty, value, .. } = s else { unreachable!("only a declaration") };
    let Expr::AddrOf { mutable, inner, raw } = &value.0 else { unreachable!("only `&x`") };
    let end = value.1.end;
    let at = |k: usize| end..end + k;
    let name = format!("__t{}", value.1.start);
    // `&u8 r = &5;`: the value is a `u8`.
    let ty = match ty.as_ref().map(|t| &t.0) {
        // `&u8[] r = &[1, 2];`: the value is an array `u8[2]`.
        Some(TypeExpr::Ptr { elem, amp: true, .. }) => match &elem.0 {
            TypeExpr::Array { elem: of, len: None, mark, .. } => match &inner.0 {
                Expr::Array(items) => Some((TypeExpr::Array { elem: of.clone(), len: Some((items.len().to_string(), elem.1.clone())), calc: None, mark: *mark }, elem.1.clone())),
                Expr::ArrayRepeat { counts, .. } => match counts.as_slice() {
                    [(Expr::Int(n), at)] => Some((TypeExpr::Array { elem: of.clone(), len: Some((n.clone(), at.clone())), calc: None, mark: *mark }, elem.1.clone())),
                    _ => None,
                },
                _ => None,
            },
            _ => Some((**elem).clone()),
        },
        _ => None,
    };
    let decl = Stmt::Let { mutable: *mutable, ty, name: (name.clone(), at(26)), value: if own { (Expr::Own(inner.clone()), at(25)) } else { (**inner).clone() }, colon_eq_with_type: None };
    let mut borrow = s.clone();
    if let Stmt::Let { value, .. } = &mut borrow {
        *value = (Expr::AddrOf { mutable: *mutable, raw: *raw, inner: Box::new((Expr::Var(name), at(27))) }, at(28));
    }
    vec![(decl, at(29)), (borrow, span.clone())]
}

/// The receiver of a method made from a use: an empty span at its start, so
/// that it differs from the call's span.
fn recv_of(e: Spanned<Expr>) -> Box<Spanned<Expr>> {
    let at = e.1.start;
    Box::new((e.0, at..at))
}

fn call(recv: Spanned<Expr>, method: &str, name_span: Span, args: Vec<Spanned<Expr>>, span: Span) -> Spanned<Expr> {
    (
        Expr::MethodCall {
            recv: recv_of(recv),
            method: (method.to_string(), name_span),
            targs: Vec::new(),
            args,
            path: false,
            of: None,
        },
        span,
    )
}

/// Rewrites the recorded uses to the methods of the operator traits.
pub fn lower(mut program: Program, ops: &HashMap<(usize, usize), OpUse>, coerce: &HashMap<(usize, usize), (usize, bool)>, kept: &KeptConsts) -> Program {
    let mut l = Lower { ops, coerce, opened_iters: HashSet::default(), promoted: Vec::new(), kept, names: Vec::new() };
    for f in &mut program.funcs {
        l.block(&mut f.checks);
        l.block(&mut f.body);
    }
    for im in &mut program.impls {
        for m in &mut im.methods {
            l.block(&mut m.func.checks);
            l.block(&mut m.func.body);
        }
    }
    for t in &mut program.traits {
        for m in &mut t.methods {
            l.block(&mut m.func.body);
        }
    }
    for g in &mut program.globals {
        if let Some(v) = &mut g.value {
            l.expr(v);
        }
    }
    for g in l.promoted {
        // (the code of a trait's default method is there once for every impl)
        if !program.globals.iter().any(|x| x.name.0 == g.name.0) {
            program.globals.push(g);
        }
    }
    program
}

struct Lower<'a> {
    ops: &'a HashMap<(usize, usize), OpUse>,
    coerce: &'a HashMap<(usize, usize), (usize, bool)>,
    /// `*r` of `foreach (x in r)`, already lowered.
    opened_iters: HashSet<(usize, usize)>,
    /// The hidden globals of `&5` (see `OpUse::Promote`).
    promoted: Vec<GlobalDecl>,
    kept: &'a KeptConsts,
    /// The kept `const`s of the function that can be seen here, with their global names.
    names: Vec<(String, String)>,
}

impl Lower<'_> {
    fn op(&self, s: &Span) -> Option<OpUse> {
        self.ops.get(&(s.start, s.end)).cloned()
    }

    fn block(&mut self, b: &mut Block) {
        for k in (0..b.len()).rev() {
            if let Stmt::Let { value, .. } = &b[k].0 {
                if let Some(OpUse::KeepTemp(own)) = self.op(&value.1) {
                    let two = keep_temp(&b[k].0, &b[k].1, own);
                    b.splice(k..=k, two);
                }
            }
        }
        let outer = self.names.len();
        for s in b.iter_mut() {
            self.stmt(s);
            if let Stmt::Const { name, value, .. } = &s.0 {
                self.keep_const(name, value);
            }
        }
        self.names.truncate(outer);
    }

    /// `const i32 K = 5;` in a function with a kept `&K`: a hidden global with the same value.
    fn keep_const(&mut self, name: &Spanned<String>, value: &Spanned<Expr>) {
        let Some(&t) = self.kept.get(&(name.1.start, name.1.end)) else { return };
        let mut g = promoted(value.clone(), t);
        g.kind = GlobalKind::Const;
        g.name.0 = format!("__c{}_{}", name.1.start, name.1.end);
        if let Some(v) = &mut g.value {
            global_names(v, &self.names);
        }
        self.names.push((name.0.clone(), g.name.0.clone()));
        self.promoted.push(g);
    }

    fn place(&mut self, p: &mut Place) {
        for seg in &mut p.path {
            if let Seg::Index(i, _) = seg {
                self.expr(i);
            }
        }
    }

    /// Whether a part of the place `e` is a borrow opened by the checker (`r` in `r.x`).
    fn opened(&self, e: &Spanned<Expr>) -> bool {
        match &e.0 {
            Expr::Field { base, .. } | Expr::Index { base, .. } => self.coerce.contains_key(&(base.1.start, base.1.end)) || self.opened(base),
            _ => false,
        }
    }

    fn stmt(&mut self, s: &mut Spanned<Stmt>) {
        if let Stmt::DerefAssign { target, value } = &s.0 {
            if let Some(OpUse::Once(held)) = self.op(&target.1) {
                s.0 = assign_once(target, value, held);
            }
        }
        if let Stmt::Assign { target, value } = &s.0 {
            let te = target.to_expr();
            if self.opened(&te) && self.op(&te.1).is_none() {
                // `r.x = 5;` through a borrow: `(*r).x = 5;`.
                s.0 = Stmt::DerefAssign { target: te, value: value.clone() };
            }
        }
        if let Stmt::Assign { target, value } = &mut s.0 {
            let te = target.to_expr();
            if let Some(op) = self.op(&te.1) {
                self.place(target);
                let mut te = target.to_expr();
                te.1 = te.1.start..te.1.start; // keep the original key free
                let (method, mut arg) = match op {
                    OpUse::Assign(m) => {
                        let Expr::Binary(_, _, r) = std::mem::replace(&mut value.0, Expr::Undefined) else { unreachable!() };
                        (m, *r)
                    }
                    OpUse::Set(m) => (m, std::mem::replace(value, (Expr::Undefined, 0..0))),
                    _ => ("set".to_string(), std::mem::replace(value, (Expr::Undefined, 0..0))),
                };
                self.expr(&mut arg);
                let span = target.to_expr().1.start..arg.1.end.max(target.to_expr().1.end);
                let name = target.to_expr().1;
                let e = call((te.0, te.1), &method, name, vec![arg], span);
                s.0 = Stmt::Expr(e);
                return;
            }
        }
        if let Stmt::Foreach { iter: iter @ ForeachIter::Range { .. }, .. } = &mut s.0 {
            let ForeachIter::Range { lo, hi, inclusive } = &*iter else { unreachable!() };
            if self.ops.contains_key(&iter_key(&(lo.1.start..hi.1.end))) {
                *iter = ForeachIter::Items(range_items(lo, hi, *inclusive));
            }
        }
        if let Stmt::Foreach { iter: ForeachIter::Items(e), .. } = &mut s.0 {
            // `foreach (x in r)`: the borrow is opened first, the loop is kept under `*r`.
            if self.coerce.contains_key(&(e.1.start, e.1.end)) {
                self.expr(e);
                self.opened_iters.insert((e.1.start, e.1.end));
            }
        }
        if let Stmt::Foreach { var, iter: ForeachIter::Items(e), body, .. } = &s.0 {
            if let Some(&OpUse::IterLoop(via, copy)) = self.ops.get(&iter_key(&e.1)) {
                s.0 = iter_loop(var, e, body, via, copy, &s.1);
            }
        }
        match &mut s.0 {
            Stmt::Let { value, .. } | Stmt::LetTuple { value, .. } | Stmt::Const { value, .. } => self.expr(value),
            Stmt::Match { value, arms } => {
                self.expr(value);
                for a in arms {
                    self.block(&mut a.body);
                }
            }
            Stmt::Asm { operands, .. } => {
                for o in operands {
                    self.expr(&mut o.value);
                    if let Some(p) = &mut o.place {
                        self.place(p);
                    }
                }
            }
            Stmt::Assign { target, value } => {
                self.place(target);
                self.expr(value);
            }
            Stmt::If { cond, then_block, else_block } => {
                self.expr(cond);
                self.block(then_block);
                if let Some(b) = else_block {
                    self.block(b);
                }
            }
            Stmt::While { cond, body } | Stmt::DoWhile { body, cond } => {
                self.expr(cond);
                self.block(body);
            }
            Stmt::For { init, cond, step, body } => {
                self.block(init);
                if let Some(c) = cond {
                    self.expr(c);
                }
                self.block(step);
                self.block(body);
            }
            Stmt::Foreach { iter, body, .. } => {
                match iter {
                    ForeachIter::Items(e) => self.expr(e),
                    ForeachIter::Range { lo, hi, .. } => {
                        self.expr(lo);
                        self.expr(hi);
                    }
                }
                self.block(body);
            }
            Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Value(e) => self.expr(e),
            Stmt::DerefAssign { target, value } => {
                self.expr(target);
                self.expr(value);
            }
            Stmt::Unsafe(b) | Stmt::Block(b) | Stmt::ConstBlock(b) => self.block(b),
            Stmt::Uninit { .. } | Stmt::Func(_) | Stmt::Break | Stmt::Continue | Stmt::Return(None) => {}
        }
    }

    fn expr(&mut self, e: &mut Spanned<Expr>) {
        if self.opened_iters.contains(&(e.1.start, e.1.end)) {
            return;
        }
        // Deref coercion: `greet(name)` -> `greet(*name)`, `heal(mut b)` -> `heal(mut *b)`.
        if let Some(&(n, mutable)) = self.coerce.get(&(e.1.start, e.1.end)) {
            let span = e.1.clone();
            let mut inner = std::mem::replace(e, (Expr::Undefined, 0..0));
            self.plain_expr(&mut inner);
            let mut x = match inner.0 {
                Expr::MutRef(p) if mutable => p.to_expr(),
                Expr::MutOf(i) if mutable => *i,
                // `f(own String::from("x"))` lends the temporary: `*String::from("x")`.
                Expr::Own(i) => *i,
                other => (other, inner.1),
            };
            // `&[1, 2]` lent as a slice: `*&x` is `x` itself.
            let mut n = n;
            if let Expr::AddrOf { inner, raw: false, .. } = &x.0 {
                if !mutable && matches!(inner.0, Expr::Var(_)) {
                    n -= 1;
                    x = (inner.0.clone(), span.clone());
                }
            }
            // Each `*` gets its own span (the checker keeps facts by span).
            for k in 1..=n {
                x = (Expr::Deref(Box::new(x)), span.start..span.end + k);
            }
            if mutable {
                x = (Expr::MutOf(Box::new(x)), span.start..span.end + n + 1);
            }
            *e = x;
            return;
        }
        self.plain_expr(e);
    }

    fn plain_expr(&mut self, e: &mut Spanned<Expr>) {
        match &e.0 {
            Expr::MutRef(p) if self.opened(&p.to_expr()) => e.0 = Expr::MutOf(Box::new(p.to_expr())),
            Expr::IncDec { place, increment, prefix } if self.opened(&place.to_expr()) && self.op(&e.1).is_none() => {
                e.0 = Expr::DerefIncDec { target: Box::new(place.to_expr()), increment: *increment, prefix: *prefix };
            }
            _ => {}
        }
        match self.op(&e.1) {
            Some(OpUse::Promote(ty)) => {
                let mut g = promoted(e.clone(), ty);
                if let Some(v) = &mut g.value {
                    global_names(v, &self.names);
                }
                e.0 = Expr::Var(g.name.0.clone());
                self.promoted.push(g);
                return;
            }
            Some(OpUse::AsSlice(mutable)) => {
                let mut inner = std::mem::replace(e, (Expr::Undefined, 0..0));
                self.sub(&mut inner);
                *e = as_slice(inner, mutable);
                return;
            }
            Some(OpUse::OwnConst) => {
                self.sub(e);
                let call = std::mem::replace(e, (Expr::Undefined, 0..0));
                let span = call.1.start..call.1.end + 37;
                *e = (Expr::Own(Box::new(call)), span);
                return;
            }
            Some(OpUse::ThisRef(mutable)) => {
                let inner = std::mem::replace(e, (Expr::Undefined, 0..0));
                *e = this_ref(inner, mutable);
                return;
            }
            Some(OpUse::SameSlice) => {
                let mut inner = std::mem::replace(e, (Expr::Undefined, 0..0));
                self.sub(&mut inner);
                let span = inner.1.clone();
                *e = as_slice((Expr::AddrOf { mutable: false, raw: false, inner: Box::new(inner) }, span), false);
                return;
            }
            Some(OpUse::Get(m)) => {
                let inner = std::mem::replace(e, (Expr::Undefined, 0..0));
                let span = inner.1.clone();
                let mut inner = inner;
                self.sub(&mut inner);
                *e = call(inner, &m, span.clone(), Vec::new(), span);
                return;
            }
            Some(OpUse::Binary(m, own, lit)) => {
                if let Expr::Binary(..) = &e.0 {
                    let span = e.1.clone();
                    let Expr::Binary(mut l, _, mut r) = std::mem::replace(&mut e.0, Expr::Undefined) else { unreachable!() };
                    self.expr(&mut l);
                    self.expr(&mut r);
                    let name = l.1.end..r.1.start;
                    if let Some(t) = lit {
                        let at = l.1.clone();
                        // (a span of its own, for what is known about the number itself)
                        *l = (Expr::Cast { ty: (t.to_string(), at.start..at.start), inner: Box::new(std::mem::replace(&mut *l, (Expr::Undefined, 0..0))) }, at.start..at.end + 1);
                    }
                    // `own` needs a span of its own: the call gets the operator's.
                    let at = if own { name.clone() } else { span.clone() };
                    let c = (Expr::MethodCall { recv: l, method: (m, name), args: vec![*r], targs: Vec::new(), path: false, of: None }, at);
                    *e = if own { (Expr::Own(Box::new(c)), span) } else { c };
                    return;
                }
            }
            Some(OpUse::Equals(m, differ)) => {
                if let Expr::Binary(..) = &e.0 {
                    let span = e.1.clone();
                    let Expr::Binary(mut l, _, mut r) = std::mem::replace(&mut e.0, Expr::Undefined) else { unreachable!() };
                    self.expr(&mut l);
                    self.expr(&mut r);
                    let name = l.1.end..r.1.start;
                    // (`!` needs a span of its own, see `Binary`)
                    let at = if differ { name.clone() } else { span.clone() };
                    let c = (Expr::MethodCall { recv: l, method: (m, name), args: vec![*r], targs: Vec::new(), path: false, of: None }, at);
                    *e = if differ { (Expr::Unary(UnOp::Not, Box::new(c)), span) } else { c };
                    return;
                }
            }
            Some(OpUse::Unary(m, own)) => {
                if let Expr::Unary(..) = &e.0 {
                    let span = e.1.clone();
                    let Expr::Unary(_, mut inner) = std::mem::replace(&mut e.0, Expr::Undefined) else { unreachable!() };
                    self.expr(&mut inner);
                    let name = span.start..inner.1.start;
                    // `own` needs a span of its own: the call gets the operator's.
                    let at = if own { name.clone() } else { span.clone() };
                    let c = (Expr::MethodCall { recv: inner, method: (m, name), args: Vec::new(), targs: Vec::new(), path: false, of: None }, at);
                    *e = if own { (Expr::Own(Box::new(c)), span) } else { c };
                    return;
                }
            }
            Some(OpUse::Assign(m)) => {
                if let Expr::IncDec { place, prefix, .. } = &mut e.0 {
                    self.place(place);
                    let p = place.to_expr();
                    let one_span = if *prefix { e.1.start..p.1.start } else { p.1.end..e.1.end };
                    let span = e.1.clone();
                    *e = call(p, &m, span.clone(), vec![(Expr::Int("1".to_string()), one_span)], span);
                    return;
                }
            }
            _ => {}
        }
        self.sub(e);
    }

    /// The expressions inside `e`.
    fn sub(&mut self, e: &mut Spanned<Expr>) {
        match &mut e.0 {
            Expr::Spread(_) => {}
            Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Char(_) | Expr::Str(_) | Expr::Bytes(_) | Expr::Var(_) | Expr::Dollar | Expr::Undefined | Expr::HasTrait(_) | Expr::GenericFn { .. } => {}
            Expr::Path { name, .. } => {
                if let Some(OpUse::Rename(n)) = self.op(&name.1) {
                    name.0 = n;
                }
            }
            Expr::Own(i)
            | Expr::MutOf(i)
            | Expr::Unary(_, i)
            | Expr::Cast { inner: i, .. }
            | Expr::Try(i)
            | Expr::AddrOf { inner: i, .. }
            | Expr::Deref(i)
            | Expr::PtrCast { inner: i, .. }
            | Expr::DerefIncDec { target: i, .. }
            | Expr::Legacy { inner: i, .. } => self.expr(i),
            Expr::MutRef(p) | Expr::IncDec { place: p, .. } => self.place(p),
            Expr::Binary(a, _, b) => {
                self.expr(a);
                self.expr(b);
            }
            Expr::Ternary(a, b, c) => {
                self.expr(a);
                self.expr(b);
                self.expr(c);
            }
            Expr::Match { value, arms } => {
                self.expr(value);
                arms.iter_mut().for_each(|a| self.block(&mut a.body));
            }
            Expr::Tuple(items) | Expr::Array(items) => items.iter_mut().for_each(|i| self.expr(i)),
            Expr::Call(f, args) => {
                self.expr(f);
                args.iter_mut().for_each(|a| self.expr(a));
            }
            Expr::Lambda(f) => self.block(&mut f.body),
            Expr::ArrayRepeat { value, counts } => {
                self.expr(value);
                counts.iter_mut().for_each(|c| self.expr(c));
            }
            Expr::Index { base, index } => {
                self.expr(base);
                if self.op(&index.1) == Some(OpUse::LenDollar) {
                    put_len(index, base);
                }
                self.expr(index);
            }
            Expr::Slice { base, lo, hi, inclusive, .. } if self.op(&e.1) == Some(OpUse::RangeIndex) => {
                // `a..$` ends after the last element: `Range { end = len() }`,
                // without `len() - 1 + 1` (that would fail on an empty value).
                let to_end = *inclusive && matches!(hi.0, Expr::Dollar);
                if to_end {
                    let d = hi.1.clone();
                    hi.0 = Expr::MethodCall { recv: Box::new((**base).clone()), method: ("len".to_string(), d.start..d.start), args: Vec::new(), targs: Vec::new(), path: false, of: None };
                }
                let inclusive = *inclusive && !to_end;
                put_len(lo, base);
                put_len(hi, base);
                // (after the copies of `base`, so that each is lowered once)
                self.expr(base);
                self.expr(lo);
                self.expr(hi);
                let lo = std::mem::replace(&mut **lo, (Expr::Undefined, 0..0));
                let hi = std::mem::replace(&mut **hi, (Expr::Undefined, 0..0));
                let at = lo.1.start..hi.1.end;
                // `a..b` includes `b` (`RangeInclusive`), `a..<b` does not (`Range`).
                let name = if inclusive { "std::core::RangeInclusive" } else { "std::core::Range" };
                let lit = Expr::StructLit {
                    name: (name.to_string(), at.start..at.start),
                    targs: Vec::new(),
                    fields: vec![(("start".to_string(), at.start..at.start), lo), (("end".to_string(), at.end..at.end), hi)],
                };
                let base = std::mem::replace(&mut **base, (Expr::Undefined, 0..0));
                e.0 = Expr::Index { base: Box::new(base), index: Box::new((lit, at)) };
            }
            Expr::Slice { base, lo, hi, .. } => {
                self.expr(base);
                self.expr(lo);
                self.expr(hi);
            }
            Expr::StructLit { fields, .. } => fields.iter_mut().for_each(|(_, v)| self.expr(v)),
            Expr::Field { base, .. } => self.expr(base),
            Expr::MethodCall { recv, args, method, .. } => {
                match self.op(&method.1) {
                    Some(OpUse::Rename(n)) => method.0 = n,
                    _ => {}
                }
                self.expr(recv);
                args.iter_mut().for_each(|a| self.expr(a));
            }
            Expr::Variant { args, variant, .. } => {
                if let Some(OpUse::Rename(n)) = self.op(&variant.1) {
                    variant.0 = n;
                }
                match args {
                VariantArgs::None => {}
                VariantArgs::Tuple(a, _) => a.iter_mut().for_each(|x| self.expr(x)),
                VariantArgs::Named(fs) => fs.iter_mut().for_each(|(_, v)| self.expr(v)),
                }
            }
        }
    }
}

/// Puts `base.len() - 1` in place of every `$` in `e` (not inside an inner `[ ]`).
fn put_len(e: &mut Spanned<Expr>, base: &Spanned<Expr>) {
    match &mut e.0 {
        Expr::Dollar => {
            let d = e.1.clone();
            let call = (
                Expr::MethodCall { recv: Box::new(base.clone()), method: ("len".to_string(), d.start..d.start), args: Vec::new(), targs: Vec::new(), path: false, of: None },
                d.clone(),
            );
            let one = (Expr::Int("1".to_string()), d.end..d.end);
            e.0 = Expr::Binary(Box::new(call), BinOp::Sub, Box::new(one));
            e.1 = d.start..d.end + 1;
        }
        Expr::Binary(a, _, b) => {
            put_len(a, base);
            put_len(b, base);
        }
        Expr::Unary(_, a) | Expr::Cast { inner: a, .. } => put_len(a, base),
        Expr::Ternary(a, b, c) => {
            put_len(a, base);
            put_len(b, base);
            put_len(c, base);
        }
        Expr::Match { value, arms } => {
            put_len(value, base);
            arms.iter_mut().filter_map(|a| a.body.last_mut()).for_each(|(s, _)| {
                if let Stmt::Value(x) = s {
                    put_len(x, base);
                }
            });
        }
        Expr::Call(_, args) => args.iter_mut().for_each(|a| put_len(a, base)),
        Expr::MethodCall { recv, args, .. } => {
            put_len(recv, base);
            args.iter_mut().for_each(|a| put_len(a, base));
        }
        _ => {}
    }
}

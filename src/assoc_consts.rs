//! Constants of types, like Rust's associated constants:
//!
//! ```text
//! impl Player { const i32 MAX_HP = 100; }
//! trait Shape { const u32 SIDES; const u32 TWICE = Self::SIDES * 2; }
//! impl Shape for Square { const u32 SIDES = 4; }
//! Player::MAX_HP      Square::TWICE      T::SIDES
//! ```
//!
//! `apply` runs on the merged program, before it is checked, and leaves only
//! things the rest of the compiler knows:
//!
//! - a value that is the same for every type argument is a global `const`
//!   (`Player::MAX_HPʺconst`), so it is data of the program and can be a length,
//! - a value that depends on a type parameter (or on `Self` of a trait) is computed by
//!   a `const fn` without parameters. A constant of a trait always has this function
//!   too: `T::SIDES` calls it for the type `T` stands for.
//!
//! No program can write the names made here, and messages show them as written
//! (`same_names::plain`).

use std::collections::{BTreeMap, VecDeque};
use crate::tables::{HashMap, HashSet};
use std::rc::Rc;

use crate::ast::*;
use crate::error::Diag;
use crate::same_names::SAME_MARK;
use crate::types::TRAIT_MARK;

/// What the checker and the editor commands need to know.
#[derive(Debug, Clone, Default)]
pub struct Lowered {
    /// The result types of the functions made here (their places). They are written
    /// `own T`, which also holds for a `T` that is copied.
    pub rets: HashSet<(usize, usize)>,
    /// Every `Type::NAME` of a constant: the place and the name of the type, the place
    /// of `NAME`, and where the constant is declared.
    pub uses: Vec<(Span, String, Span, Span)>,
    /// The globals made here, and where one is used outside of other constants.
    pub made: HashSet<String>,
    pub used: HashMap<String, Span>,
    /// `(Human as Pilot)::make`: the trait of the function, by the place of its name.
    pub chosen: HashMap<(usize, usize), String>,
    /// Some value is given by a function (`T::NAME`).
    pub calls: bool,
}

/// The name of the function that gives the value of the constant `name`.
fn fn_name(name: &str) -> String {
    format!("{name}{SAME_MARK}const")
}

/// Whether a function (`SIDESʺconst`, `Square::SIDESʺconst[f64]`) or a global stands for a constant.
pub fn is_const_name(name: &str) -> bool {
    name.contains(&fn_name(""))
}

fn plain_name(name: &str) -> &str {
    name.split(SAME_MARK).next().unwrap_or(name)
}

/// The name of the global with the value; `more` keeps constants of one name apart.
fn global_name(owner: &str, name: &str, more: &str) -> String {
    let more: String = more.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
    // (never the name of the function)
    format!("{owner}::{}_{more}", fn_name(name))
}

// ----- walking -----------------------------------------------------------------

/// Changes expressions and types; a node comes before its parts.
pub trait Rewrite {
    fn expr(&mut self, _e: &mut Spanned<Expr>) {}
    fn ty(&mut self, _t: &mut Spanned<TypeExpr>) {}
    /// Around the counts of `[v; count]`.
    fn counts(&mut self, _inside: bool) {}
    /// Around a function with type parameters of its own.
    fn generics(&mut self, _g: &[GenericParam], _wheres: &[WhereClause], _inside: bool) {}
}

pub fn walk_ty(v: &mut dyn Rewrite, t: &mut Spanned<TypeExpr>) {
    v.ty(t);
    match &mut t.0 {
        TypeExpr::Named { .. } => {}
        TypeExpr::Value { calc, .. } => {
            v.counts(true);
            walk_expr(v, calc);
            v.counts(false);
        }
        TypeExpr::Tuple { elems, .. } => elems.iter_mut().for_each(|e| walk_ty(v, e)),
        TypeExpr::Generic { args, .. } => args.iter_mut().for_each(|e| walk_ty(v, e)),
        TypeExpr::Array { elem, calc, .. } => {
            walk_ty(v, elem);
            if let Some(c) = calc {
                v.counts(true);
                walk_expr(v, c);
                v.counts(false);
            }
        }
        TypeExpr::Ptr { elem, .. } | TypeExpr::Lifetime { inner: elem, .. } => walk_ty(v, elem),
        TypeExpr::Func { ret, params, .. } => {
            walk_ty(v, ret);
            params.iter_mut().for_each(|p| walk_ty(v, &mut p.1));
        }
    }
}

pub fn walk_func(v: &mut dyn Rewrite, f: &mut Func) {
    v.generics(&f.generics, &f.wheres, true);
    walk_wheres(v, &mut f.wheres);
    walk_ty(v, &mut f.ret);
    f.params.iter_mut().for_each(|p| walk_ty(v, &mut p.ty));
    f.contracts.req.iter_mut().chain(&mut f.contracts.ens).for_each(|c| walk_expr(v, c));
    walk_block(v, &mut f.checks);
    walk_block(v, &mut f.body);
    v.generics(&f.generics, &f.wheres, false);
}

fn walk_wheres(v: &mut dyn Rewrite, w: &mut [WhereClause]) {
    for c in w {
        c.trait_args.iter_mut().flatten().for_each(|t| walk_ty(v, t));
        c.assoc.iter_mut().flatten().for_each(|(_, t)| walk_ty(v, t));
    }
}

fn walk_place(v: &mut dyn Rewrite, p: &mut Place) {
    for seg in &mut p.path {
        if let Seg::Index(i, _) = seg {
            walk_expr(v, i);
        }
    }
}

pub fn walk_block(v: &mut dyn Rewrite, b: &mut Block) {
    b.iter_mut().for_each(|s| walk_stmt(v, &mut s.0));
}

fn walk_stmt(v: &mut dyn Rewrite, s: &mut Stmt) {
    match s {
        Stmt::Let { ty, value, .. } => {
            if let Some(t) = ty {
                walk_ty(v, t);
            }
            walk_expr(v, value);
        }
        Stmt::Const { ty, value, .. } => {
            walk_ty(v, ty);
            v.counts(true);
            walk_expr(v, value);
            v.counts(false);
        }
        Stmt::Uninit { ty, .. } => walk_ty(v, ty),
        Stmt::LetTuple { value: e, .. } | Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Value(e) => walk_expr(v, e),
        Stmt::Match { value, arms } => {
            walk_expr(v, value);
            arms.iter_mut().for_each(|a| walk_block(v, &mut a.body));
        }
        Stmt::Asm { operands, .. } => {
            for o in operands {
                if let Some(p) = &mut o.place {
                    walk_place(v, p);
                }
                walk_expr(v, &mut o.value);
            }
        }
        Stmt::Assign { target, value } => {
            walk_place(v, target);
            walk_expr(v, value);
        }
        Stmt::If { cond, then_block, else_block } => {
            walk_expr(v, cond);
            walk_block(v, then_block);
            if let Some(b) = else_block {
                walk_block(v, b);
            }
        }
        Stmt::While { cond, body } | Stmt::DoWhile { body, cond } => {
            walk_expr(v, cond);
            walk_block(v, body);
        }
        Stmt::For { init, cond, step, body } => {
            walk_block(v, init);
            if let Some(c) = cond {
                walk_expr(v, c);
            }
            walk_block(v, step);
            walk_block(v, body);
        }
        Stmt::Foreach { iter, body, .. } => {
            match iter {
                ForeachIter::Items(e) => walk_expr(v, e),
                ForeachIter::Range { lo, hi, .. } => {
                    walk_expr(v, lo);
                    walk_expr(v, hi);
                }
            }
            walk_block(v, body);
        }
        Stmt::DerefAssign { target, value } => {
            walk_expr(v, target);
            walk_expr(v, value);
        }
        Stmt::Unsafe(b) | Stmt::Block(b) | Stmt::ConstBlock(b) => walk_block(v, b),
        Stmt::Func(_) | Stmt::Break | Stmt::Continue | Stmt::Return(None) => {}
    }
}

pub fn walk_expr(v: &mut dyn Rewrite, e: &mut Spanned<Expr>) {
    v.expr(e);
    match &mut e.0 {
        Expr::Spread(_) | Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Char(_) | Expr::Str(_) | Expr::Bytes(_) | Expr::Var(_) | Expr::Dollar | Expr::Undefined | Expr::HasTrait(_) => {}
        Expr::Own(i)
        | Expr::MutOf(i)
        | Expr::Unary(_, i)
        | Expr::Cast { inner: i, .. }
        | Expr::Try(i)
        | Expr::AddrOf { inner: i, .. }
        | Expr::Deref(i)
        | Expr::DerefIncDec { target: i, .. }
        | Expr::Legacy { inner: i, .. }
        | Expr::Field { base: i, .. } => walk_expr(v, i),
        Expr::PtrCast { ty, inner } => {
            walk_ty(v, ty);
            walk_expr(v, inner);
        }
        Expr::MutRef(p) | Expr::IncDec { place: p, .. } => walk_place(v, p),
        Expr::Binary(a, _, b) | Expr::Index { base: a, index: b } => {
            walk_expr(v, a);
            walk_expr(v, b);
        }
        Expr::Ternary(a, b, c) | Expr::Slice { base: a, lo: b, hi: c, .. } => {
            walk_expr(v, a);
            walk_expr(v, b);
            walk_expr(v, c);
        }
        Expr::Match { value, arms } => {
            walk_expr(v, value);
            arms.iter_mut().for_each(|a| walk_block(v, &mut a.body));
        }
        Expr::Tuple(items) | Expr::Array(items) => items.iter_mut().for_each(|i| walk_expr(v, i)),
        Expr::Call(f, args) => {
            walk_expr(v, f);
            args.iter_mut().for_each(|a| walk_expr(v, a));
        }
        Expr::Lambda(f) => walk_func(v, f),
        Expr::ArrayRepeat { value, counts } => {
            walk_expr(v, value);
            v.counts(true);
            counts.iter_mut().for_each(|c| walk_expr(v, c));
            v.counts(false);
        }
        Expr::StructLit { fields, targs, .. } => {
            targs.iter_mut().for_each(|t| walk_ty(v, t));
            fields.iter_mut().for_each(|(_, x)| walk_expr(v, x));
        }
        Expr::MethodCall { recv, targs, args, .. } => {
            targs.iter_mut().for_each(|t| walk_ty(v, t));
            walk_expr(v, recv);
            args.iter_mut().for_each(|a| walk_expr(v, a));
        }
        Expr::Variant { targs, fn_targs, args, .. } => {
            targs.iter_mut().chain(fn_targs).for_each(|t| walk_ty(v, t));
            match args {
                VariantArgs::None => {}
                VariantArgs::Tuple(a, _) => a.iter_mut().for_each(|x| walk_expr(v, x)),
                VariantArgs::Named(fs) => fs.iter_mut().for_each(|(_, x)| walk_expr(v, x)),
            }
        }
        Expr::Path { targs, fn_targs, .. } => targs.iter_mut().chain(fn_targs).for_each(|t| walk_ty(v, t)),
        Expr::GenericFn { targs, .. } => targs.iter_mut().for_each(|t| walk_ty(v, t)),
    }
}

/// Every expression of the program (and every type in functions).
pub fn walk_program(v: &mut dyn Rewrite, p: &mut Program) {
    p.funcs.iter_mut().for_each(|f| walk_func(v, f));
    let methods = p.traits.iter_mut().flat_map(|t| &mut t.methods).chain(p.impls.iter_mut().flat_map(|i| &mut i.methods));
    methods.for_each(|m| walk_func(v, &mut m.func));
    let consts = p.traits.iter_mut().flat_map(|t| &mut t.consts).chain(p.impls.iter_mut().flat_map(|i| &mut i.consts));
    consts.filter_map(|c| c.value.as_mut()).for_each(|x| walk_expr(v, x));
    p.globals.iter_mut().filter_map(|g| g.value.as_mut()).for_each(|x| walk_expr(v, x));
}

/// Every expression and every type of the program.
pub fn walk_all(v: &mut dyn Rewrite, p: &mut Program) {
    fn generics(v: &mut dyn Rewrite, g: &mut [GenericParam]) {
        g.iter_mut().filter_map(|g| g.default.as_mut()).for_each(|t| walk_ty(v, t));
    }
    walk_program(v, p);
    p.aliases.iter_mut().for_each(|a| walk_ty(v, &mut a.target));
    for s in &mut p.structs {
        generics(v, &mut s.generics);
        walk_wheres(v, &mut s.wheres);
        s.fields.iter_mut().for_each(|f| walk_ty(v, &mut f.ty));
    }
    for e in &mut p.enums {
        generics(v, &mut e.generics);
        walk_wheres(v, &mut e.wheres);
        for x in &mut e.variants {
            match &mut x.data {
                VariantData::None => {}
                VariantData::Tuple(ts) => ts.iter_mut().for_each(|t| walk_ty(v, t)),
                VariantData::Named(fs) => fs.iter_mut().for_each(|f| walk_ty(v, &mut f.ty)),
            }
        }
    }
    for t in &mut p.traits {
        generics(v, &mut t.generics);
        walk_wheres(v, &mut t.assoc_bounds);
        t.consts.iter_mut().for_each(|c| walk_ty(v, &mut c.ty));
    }
    for i in &mut p.impls {
        walk_wheres(v, &mut i.wheres);
        i.trait_args.iter_mut().chain(&mut i.target_args).chain(&mut i.target_tuple).chain(i.assoc.iter_mut().map(|a| &mut a.1)).chain(i.consts.iter_mut().map(|c| &mut c.ty)).for_each(|t| walk_ty(v, t));
    }
    p.globals.iter_mut().filter_map(|g| g.ty.as_mut()).for_each(|t| walk_ty(v, t));
}

/// Whether the program has `(Type as Trait)::name` somewhere.
struct AnyOfTrait(bool);

impl Rewrite for AnyOfTrait {
    fn expr(&mut self, e: &mut Spanned<Expr>) {
        self.0 |= matches!(&e.0, Expr::Path { name, .. } if name.0.ends_with(OF_TRAIT));
    }

    fn ty(&mut self, t: &mut Spanned<TypeExpr>) {
        self.0 |= matches!(&t.0, TypeExpr::Array { len: Some((n, _)), .. } if n.contains(SAME_MARK));
    }
}

/// Every name in a value or a type; `T::Output` counts as `T`.
#[derive(Default)]
struct Names(HashSet<String>);

impl Names {
    fn add(&mut self, n: &str) {
        self.0.insert(n.split("::").next().unwrap_or(n).to_string());
    }
}

impl Rewrite for Names {
    fn expr(&mut self, e: &mut Spanned<Expr>) {
        match &e.0 {
            Expr::Var(n) => self.add(n),
            Expr::Path { ty, .. } | Expr::Variant { ty, .. } | Expr::Cast { ty, .. } => self.add(&ty.0),
            Expr::StructLit { name, .. } | Expr::GenericFn { name, .. } => self.add(&name.0),
            _ => {}
        }
    }

    fn ty(&mut self, t: &mut Spanned<TypeExpr>) {
        match &t.0 {
            TypeExpr::Named { name, .. } | TypeExpr::Generic { name, .. } => self.add(name),
            TypeExpr::Array { len: Some(l), calc: None, .. } => self.add(&l.0),
            _ => {}
        }
    }
}

/// Puts types in the place of names: `Self`, and in a default value of a trait its
/// parameters and associated types.
struct Fill<'a> {
    with: &'a HashMap<String, TypeExpr>,
    enums: &'a HashSet<String>,
}

impl Fill<'_> {
    /// `Self { x = 1 }`, `Self::make()`: the name of the type with its arguments.
    fn name(&self, n: &mut String, targs: &mut Vec<Spanned<TypeExpr>>) {
        match self.with.get(n.as_str()) {
            Some(TypeExpr::Named { name, .. }) => *n = name.clone(),
            Some(TypeExpr::Generic { name, args, .. }) => {
                *n = name.clone();
                *targs = args.clone();
            }
            _ => {}
        }
    }
}

impl Rewrite for Fill<'_> {
    fn expr(&mut self, e: &mut Spanned<Expr>) {
        match &mut e.0 {
            Expr::StructLit { name, targs, .. } => self.name(&mut name.0, targs),
            Expr::Cast { ty, .. } => self.name(&mut ty.0, &mut Vec::new()),
            // A number parameter.
            Expr::Var(n) => match self.with.get(n.as_str()) {
                Some(TypeExpr::Named { name, .. }) if name.starts_with(|c: char| c.is_ascii_digit()) => e.0 = Expr::Int(name.clone()),
                Some(TypeExpr::Named { name, .. }) => *n = name.clone(),
                _ => {}
            },
            Expr::Path { ty, targs, name, .. } => {
                self.name(&mut ty.0, targs);
                if self.enums.contains(&ty.0) {
                    // `Self::Red`: the parser did not know that `Self` is an enum.
                    e.0 = Expr::Variant { ty: ty.clone(), targs: std::mem::take(targs), variant: name.clone(), args: VariantArgs::None, fn_targs: Vec::new() };
                }
            }
            Expr::MethodCall { recv, method, targs, args, path: true, .. } => {
                let Expr::Var(n) = &recv.0 else { return };
                let (mut of, mut of_args) = (n.clone(), Vec::new());
                self.name(&mut of, &mut of_args);
                if of == *n {
                    return;
                }
                let ty = (of, recv.1.clone());
                if self.enums.contains(&ty.0) {
                    e.0 = Expr::Variant { ty, targs: of_args, variant: method.clone(), args: VariantArgs::Tuple(std::mem::take(args), method.1.end..e.1.end), fn_targs: std::mem::take(targs) };
                } else if crate::types::Type::from_name(&ty.0).is_some() {
                    recv.0 = Expr::Var(ty.0);
                } else {
                    let path = Expr::Path { ty, targs: of_args, name: method.clone(), fn_targs: std::mem::take(targs) };
                    e.0 = Expr::Call(Box::new((path, recv.1.start..method.1.end)), std::mem::take(args));
                }
            }
            _ => {}
        }
    }

    fn ty(&mut self, t: &mut Spanned<TypeExpr>) {
        if let TypeExpr::Array { len: Some((n, _)), calc: None, .. } = &mut t.0 {
            self.name(n, &mut Vec::new());
        }
        if let TypeExpr::Named { name, mark, .. } = &mut t.0 {
            if let Some(other) = self.with.get(name.strip_prefix("Self::").unwrap_or(name.as_str())) {
                // (`own Self`: the mark belongs to the place)
                let own = std::mem::replace(mark, Mode::Read);
                t.0 = other.clone();
                if own != Mode::Read {
                    if let TypeExpr::Named { mark, .. } | TypeExpr::Generic { mark, .. } | TypeExpr::Tuple { mark, .. } | TypeExpr::Array { mark, .. } | TypeExpr::Ptr { mark, .. } = &mut t.0 {
                        *mark = own;
                    }
                }
            }
        }
    }
}

// ----- the constants -------------------------------------------------------------

/// A constant that a type has.
#[derive(Clone)]
struct Found {
    /// Where it is declared (its name).
    decl: Span,
    /// The global with its value, when it is the same for every type argument.
    global: Option<String>,
    /// The function with its value, when it has one.
    func: Option<String>,
    /// The trait it comes from, with its arguments as written.
    of_trait: Option<String>,
    /// Declared without `pub` in an `impl` of the type itself.
    private: bool,
    /// How to compute the value for one type, when it depends on the type.
    from: Option<Rc<PerType>>,
}

/// A constant whose value depends on the type, with the `impl` it is in.
struct PerType {
    c: AssocConst,
    /// `impl<T> Shape for T`.
    blanket: bool,
    /// The parameters of the `impl` and its type as written.
    params: Vec<GenericParam>,
    target_args: Vec<Spanned<TypeExpr>>,
    target: String,
    /// The trait (its full name) with the arguments, and what stands for its parameters.
    tr: Option<String>,
    trait_args: Vec<Spanned<TypeExpr>>,
    with: HashMap<String, TypeExpr>,
}

/// What `Self` and the names of type parameters mean at a place.
#[derive(Clone, Default)]
struct Where {
    /// In an `impl`: the type as written after `for`, and whether the `impl` has type parameters.
    imp: Option<(String, Vec<Spanned<TypeExpr>>, bool)>,
    /// In a trait: its name.
    tr: Option<String>,
    /// In a default value of a trait, with a known type as `Self`: the trait.
    /// `Self::X` is a constant of the trait there, whatever else the type has.
    of: Option<String>,
    params: Vec<String>,
    /// The traits asked of type parameters.
    bounds: Vec<(String, String)>,
}

fn bounds(wheres: &[WhereClause]) -> impl Iterator<Item = (String, String)> + '_ {
    wheres.iter().flat_map(|w| w.traits.iter().map(|t| (w.param.0.clone(), t.0.clone())))
}

struct Tables {
    /// By the name of the type, then the name of the constant.
    consts: HashMap<String, HashMap<String, Vec<Found>>>,
    /// The constants of each trait (without `TRAIT_MARK`), with the place of the declaration.
    traits: HashMap<String, HashMap<String, Span>>,
    supers: HashMap<String, Vec<String>>,
    /// The constants of traits implemented for every type (`impl<T> Shape for T`).
    blanket: HashMap<String, Vec<Found>>,
    aliases: HashMap<String, TypeExpr>,
    structs: HashSet<String>,
    enums: HashSet<String>,
    /// The variants of each enum: they come before its constants.
    variants: HashSet<(String, String)>,
    /// The traits as written, by their full names, for `(X as Trait)::name`.
    decls: HashMap<String, TraitDecl>,
    /// The arguments of the impls of a trait for a type without parameters: `(type, trait)`.
    impl_args: HashMap<(String, String), Vec<Vec<Spanned<TypeExpr>>>>,
    /// The impls whose functions can be named by the type: `(type, trait)` with the trait's
    /// arguments in the name.
    impls: HashSet<(String, String)>,
}

fn plain_trait(tr: &str) -> &str {
    tr.trim_end_matches(TRAIT_MARK)
}

impl Tables {
    /// The place of the constant `name` of the trait `tr` or of a trait it asks for.
    fn trait_const(&self, tr: &str, name: &str) -> Option<&Span> {
        let tr = plain_trait(tr);
        self.traits.get(tr).and_then(|c| c.get(name)).or_else(|| self.supers.get(tr)?.iter().find_map(|s| self.trait_const(s, name)))
    }

    /// Any trait with a constant of this name.
    fn any_trait(&self, name: &str) -> Option<&Span> {
        self.traits.values().find_map(|c| c.get(name))
    }
}

enum Use {
    /// The global with the value.
    Global(String),
    /// A call of the function with the value: `T::f()`, `Self::f()` in a trait.
    OfParam(String),
    /// ... of a type: `Buffer<u8>::f()`.
    Of(String, String, Vec<Spanned<TypeExpr>>),
    /// The function of a trait that the type has: `Human::make`.
    Func(String, String, Vec<Spanned<TypeExpr>>, Vec<Spanned<TypeExpr>>),
    /// A call of a function made for it, `value<Square>()`: see `Resolve::through`.
    Through(String, Vec<Spanned<TypeExpr>>),
}

struct Resolve<'a> {
    t: &'a Tables,
    vis: &'a Visibility,
    at: Where,
    /// In a place where the value itself must be known (a count, another constant).
    known: usize,
    uses: Vec<(Span, String, Span, Span)>,
    /// See `Lowered`; nothing is noted inside the value of a constant (`inside`).
    used: HashMap<String, Span>,
    calls: bool,
    inside: bool,
    errors: Vec<Diag>,
    /// Globals made for single types on the way (`Resolve::for_type`).
    more: Vec<(GlobalDecl, Where, HashMap<String, TypeExpr>)>,
    known_made: HashSet<String>,
    /// The functions `through` needs: name → the trait and the constant.
    helpers: BTreeMap<String, (String, String)>,
    /// The functions `(X as Trait)::f(...)` needs: name → the trait and its function.
    fns: BTreeMap<String, (String, String)>,
    chosen: HashMap<(usize, usize), String>,
}

impl Resolve<'_> {
    /// `Square::TWICE`, `Buffer<u8, 4>::SIZE` where the value must be known: a global with the
    /// value for this type. `None`: the type is not known here, or the value is not a simple one.
    fn for_type(&mut self, f: &PerType, of: &str, args: &[Spanned<TypeExpr>], more: &str) -> Option<String> {
        if !is_scalar(&f.c.ty.0) {
            return None;
        }
        let mut names = Names::default();
        args.iter().for_each(|a| walk_ty(&mut names, &mut a.clone()));
        if names.0.contains("Self") || self.at.params.iter().any(|p| names.0.contains(p)) {
            return None;
        }
        let this = type_of(of, args);
        let mut with = f.with.clone();
        if f.blanket {
            with.insert(f.target.clone(), this.0.clone());
        }
        // `impl<T, usize N> Buffer<T, N>`: what `T` and `N` are.
        for (p, a) in f.target_args.iter().zip(args) {
            match &p.0 {
                TypeExpr::Named { name, .. } if f.params.iter().any(|g| g.name.0 == *name) => {
                    with.insert(name.clone(), a.0.clone());
                }
                _ => {}
            }
        }
        if f.params.iter().any(|g| !with.contains_key(&g.name.0)) {
            return None;
        }
        with.remove("Self");
        let g = global_name(&type_expr_text(&this.0), &f.c.name.0, more);
        if self.known_made.insert(g.clone()) {
            let mut made = global(&g, &f.c, f.c.value.clone()?);
            let mut fill = Fill { with: &with, enums: &self.t.enums };
            made.value.iter_mut().for_each(|v| walk_expr(&mut fill, v));
            let place = Where { imp: Some((of.to_string(), args.to_vec(), false)), tr: None, of: f.tr.clone(), params: Vec::new(), bounds: Vec::new() };
            self.more.push((made, place, HashMap::from_iter([("Self".to_string(), this.0)])));
        }
        Some(g)
    }

    /// `Square::TWICE` of `impl<T> Twice for T`: a call of a generic function that reads
    /// `T::TWICE` with `T : Twice`, for the type `Square`.
    fn through(&mut self, f: &PerType, this: Spanned<TypeExpr>) -> Option<Use> {
        let tr = f.tr.clone()?;
        let name = format!("{}::{}_of", plain_trait(&tr), fn_name(&f.c.name.0));
        self.helpers.entry(name.clone()).or_insert((tr, f.c.name.0.clone()));
        let with = HashMap::from_iter([(f.target.clone(), this.0.clone())]);
        let mut args = f.trait_args.clone();
        let mut fill = Fill { with: &with, enums: &self.t.enums };
        args.iter_mut().for_each(|a| walk_ty(&mut fill, a));
        Some(Use::Through(name, std::iter::once(this).chain(args).collect()))
    }

    fn error(&mut self, at: &Span, msg: String, help: String) {
        let mut d = Diag::new(at.clone(), msg);
        d.help(help);
        self.errors.push(d);
    }

    /// The type `this` as a name with arguments, when it is known here (not a type parameter,
    /// a tuple or a slice).
    fn known_type(&self, this: &TypeExpr) -> Option<(String, Vec<Spanned<TypeExpr>>, bool)> {
        let (mut of, mut args) = match this {
            TypeExpr::Named { name, .. } => (name.clone(), Vec::new()),
            TypeExpr::Generic { name, args, .. } => (name.clone(), args.clone()),
            _ => return None,
        };
        let mut own = false;
        if of == "Self" {
            if self.at.tr.is_some() {
                return None;
            }
            (of, args, own) = self.at.imp.clone()?;
        }
        if self.at.params.contains(&of) || of.starts_with("Self::") {
            return None;
        }
        for _ in 0..16 {
            match self.t.aliases.get(&of) {
                Some(TypeExpr::Named { name, .. }) => of = name.clone(),
                Some(TypeExpr::Generic { name, args: a, .. }) => (of, args) = (name.clone(), a.clone()),
                Some(_) => return None,
                None => break,
            }
        }
        Some((of, args, own))
    }

    /// `(this as tr<args>)::name`, a constant or (with `call`) a function without `this`.
    /// `None`: an error was reported.
    fn of_trait(&mut self, tr: &Spanned<String>, targs: &[Spanned<TypeExpr>], name: &Spanned<String>, fn_targs: &[Spanned<TypeExpr>], call: bool) -> Option<Use> {
        let short = |t: &str| t.rsplit("::").next().unwrap_or(t).to_string();
        let (this, args) = targs.split_first()?;
        let (what, shown, x) = (plain_name(&name.0).to_string(), short(&tr.0), short(&type_expr_text(&this.0)));
        if !self.t.decls.contains_key(&tr.0) {
            self.error(&tr.1, format!("`{shown}` is not a trait"), "behind `as` stands the name of a trait: `(Type as Trait)::NAME`".to_string());
            return None;
        }
        // The declaration that is meant, with all its arguments.
        let (mut full, mut args) = (tr.0.clone(), args.to_vec());
        let known = self.known_type(&this.0);
        if let Some(marked) = self.t.decls.get(&format!("{}{TRAIT_MARK}", tr.0)) {
            full = crate::trait_defaults::choose(marked, &tr.0, &mut args, &this.0, &tr.1);
        } else if let (true, Some((of, ..))) = (args.is_empty(), &known) {
            // The only impl of a generic trait.
            if let Some([only]) = self.t.impl_args.get(&(of.clone(), full.clone())).map(Vec::as_slice) {
                args = only.clone();
            }
        }
        let decl = &self.t.decls[&full];
        if decl.generics.len() != args.len() {
            let names: Vec<&str> = decl.generics.iter().map(|g| g.name.0.as_str()).collect();
            let (n, help) = (names.len(), if names.is_empty() { format!("write `({x} as {shown})::{what}`") } else { format!("say which one is meant: `({x} as {shown}<{}>)::{what}`", names.join(", ")) });
            self.error(&tr.1, format!("trait `{shown}` has {n} type argument(s), but {} were given", args.len()), help);
            return None;
        }
        if let Some(c) = decl.consts.iter().find(|c| c.name.0 == what) {
            let at = c.name.1.clone();
            self.uses.push((tr.1.clone(), tr.0.clone(), name.1.clone(), at.clone()));
            if let Some((of, of_args, own)) = known {
                self.uses.push((this.1.clone(), of.clone(), name.1.clone(), at));
                let from = if args.is_empty() { tr.0.clone() } else { format!("{}<{}>", tr.0, args.iter().map(|a| type_expr_text(&a.0)).collect::<Vec<_>>().join(", ")) };
                let list = self.t.consts.get(&of).and_then(|c| c.get(&what)).into_iter().flatten().chain(self.t.blanket.get(&what).into_iter().flatten());
                if let Some(found) = list.clone().find(|f| f.of_trait.as_ref() == Some(&from)).cloned() {
                    return self.of_type(found, of, of_args, own, &this.1);
                }
            }
            if let (TypeExpr::Array { len: None, .. }, true) = (&this.0, args.is_empty()) {
                // `(u8[] as Shape)::ID`: a slice is no type argument, but its constant may be the same for all.
                let own = type_expr_text(&this.0);
                let of = |k: &String| *k == own || k.strip_suffix("[]").is_some_and(|e| crate::types::Type::from_name(e).is_none() && !self.t.structs.contains(e) && !self.t.enums.contains(e) && e.chars().all(|c| c.is_alphanumeric() || c == '_'));
                let found = self.t.consts.iter().filter(|(k, _)| of(k)).filter_map(|(_, c)| c.get(&what)).flatten().find(|f| f.of_trait.as_ref() == Some(&tr.0));
                if let Some(g) = found.and_then(|f| f.global.clone()) {
                    return Some(Use::Global(g));
                }
            }
            let helper = format!("{full}::{}_of", fn_name(&what));
            self.helpers.entry(helper.clone()).or_insert((full, what));
            return Some(Use::Through(helper, std::iter::once(this.clone()).chain(args).collect()));
        }
        let Some(m) = decl.methods.iter().find(|m| m.func.name.0 == what) else {
            self.error(&name.1, format!("trait `{shown}` has no constant or function `{what}`"), "`as` gives only what the trait itself declares".to_string());
            return None;
        };
        if m.receiver.is_some() {
            self.error(&name.1, format!("`{what}` of the trait `{shown}` takes `this`, so it is called on a value"), format!("write `(value as {shown}).{what}(...)`"));
            return None;
        }
        let at = m.func.name.1.clone();
        self.uses.push((tr.1.clone(), tr.0.clone(), name.1.clone(), at.clone()));
        if let Some((of, of_args, _)) = known {
            self.uses.push((this.1.clone(), of.clone(), name.1.clone(), at));
            let named = self.t.structs.contains(&of) || self.t.enums.contains(&of) || crate::types::Type::from_name(&of).is_some();
            let variant = self.t.variants.contains(&(of.clone(), what.clone()));
            if named && !variant && self.t.impls.contains(&(of.clone(), variant_name(&full, &args))) {
                self.chosen.insert((name.1.start, name.1.end), full);
                return Some(Use::Func(variant_name(&what, &args), of, of_args, fn_targs.to_vec()));
            }
        }
        if !call {
            self.error(&name.1, format!("`({x} as {shown})::{what}` can only be called"), "write the arguments behind it, or put the call into a function of your own".to_string());
            return None;
        }
        let helper = format!("{full}::{what}{OF_TRAIT}");
        self.fns.entry(helper.clone()).or_insert((full, what));
        Some(Use::Through(helper, std::iter::once(this.clone()).chain(args).chain(fn_targs.iter().cloned()).collect()))
    }

    /// What `ty<targs>::name` is, when it is a constant.
    fn find(&mut self, ty: &Spanned<String>, targs: &[Spanned<TypeExpr>], name: &Spanned<String>) -> Option<Use> {
        let first = ty.0.split("::").next().unwrap_or(&ty.0);
        let is_param = self.at.params.iter().any(|p| p == first);
        if is_param || (first == "Self" && ty.0 != "Self") {
            // `T::TWICE` of `impl<T> Twice for T where T : Shape`, where `T` has only `Shape`.
            let asked = self.at.bounds.iter().any(|(p, t)| *p == ty.0 && self.t.trait_const(t, &name.0).is_some());
            if let (false, Some([found])) = (asked, self.t.blanket.get(&name.0).map(Vec::as_slice)) {
                self.uses.push((ty.1.clone(), ty.0.clone(), name.1.clone(), found.decl.clone()));
                return match (&found.global, &found.from) {
                    (None, Some(from)) => self.through(from, (type_of(&ty.0, &[]).0, ty.1.clone())),
                    (g, _) => g.clone().map(Use::Global),
                };
            }
            // `T::SIDES`, `T::Error::CODE`: the checker finds the trait.
            let Some(decl) = self.t.any_trait(&name.0).cloned() else {
                if name.0.chars().any(char::is_lowercase) {
                    return None;
                }
                let mut d = Diag::new(name.1.clone(), format!("`{}` has no constant `{}`", ty.0, name.0));
                d.label("no trait has a constant of this name");
                d.help(format!("declare it in a trait (`const i32 {};`) and ask for the trait: `where {} : ...`", name.0, ty.0));
                self.errors.push(d);
                return Some(Use::Global(String::new()));
            };
            self.uses.push((ty.1.clone(), ty.0.clone(), name.1.clone(), decl));
            return Some(Use::OfParam(fn_name(&name.0)));
        }
        let (mut of, mut of_args) = (ty.0.clone(), targs.to_vec());
        let mut own = false;
        if of == "Self" {
            if let Some(tr) = &self.at.tr {
                let decl = self.t.trait_const(tr, &name.0)?.clone();
                self.uses.push((ty.1.clone(), ty.0.clone(), name.1.clone(), decl));
                return Some(Use::OfParam(fn_name(&name.0)));
            }
            let (target, args, generic) = self.at.imp.clone()?;
            (of, of_args) = (target, args);
            own = generic;
        }
        for _ in 0..16 {
            match self.t.aliases.get(&of) {
                Some(TypeExpr::Named { name, .. }) => of = name.clone(),
                Some(TypeExpr::Generic { name, args, .. }) => {
                    of = name.clone();
                    of_args = args.clone();
                }
                _ => break,
            }
        }
        if self.t.variants.contains(&(of.clone(), name.0.clone())) {
            return None;
        }
        let mut all: Vec<Found> = self.t.consts.get(&of).and_then(|c| c.get(&name.0)).cloned().unwrap_or_default();
        if let (Some(tr), "Self") = (&self.at.of, ty.0.as_str()) {
            let mut traits = vec![plain_trait(tr)];
            let mut i = 0;
            while let Some(t) = traits.get(i) {
                traits.extend(self.t.supers.get(*t).into_iter().flatten().map(|s| plain_trait(s)).filter(|s| !traits.contains(s)).collect::<Vec<_>>());
                i += 1;
            }
            all.retain(|f| f.of_trait.as_ref().is_some_and(|t| traits.contains(&t.split('<').next().unwrap_or(t))));
        }
        // A constant of the type itself comes before those of its traits, as in Rust.
        if all.iter().any(|f| f.of_trait.is_none()) {
            all.retain(|f| f.of_trait.is_none());
        }
        if all.is_empty() {
            // `impl<T> Shape for T`
            all = self.t.blanket.get(&name.0).cloned().unwrap_or_default();
        }
        if let (true, Some(decl)) = (all.is_empty(), self.t.trait_const(&of, &name.0)) {
            let mut d = Diag::new(name.1.clone(), format!("`{}` is a trait: it is not clear whose `{}` is meant", ty.0, name.0));
            d.label("every type has its own value");
            d.note(decl.clone(), "declared here");
            d.help(format!("write the name of a type that has the trait, or `T::{}` in a generic function with `where T : {}`", name.0, ty.0));
            self.errors.push(d);
            return Some(Use::Global(String::new()));
        }
        let found = all.first().cloned()?;
        if all.len() > 1 {
            let from: Vec<String> = all.iter().filter_map(|f| f.of_trait.as_ref().map(|t| format!("`{t}`"))).collect();
            let mut d = Diag::new(name.1.clone(), format!("`{}` has the constant `{}` from several traits: {}", ty.0, name.0, from.join(", ")));
            d.label("which one is meant is not clear");
            for f in &all {
                d.note(f.decl.clone(), "one is declared here");
            }
            d.help(format!("say which one is meant: `({} as {})::{}`", ty.0, from[0].trim_matches('`'), name.0));
            self.errors.push(d);
            return Some(Use::Global(String::new()));
        }
        if found.private {
            let owner = self.vis.item_module.get(&of).cloned().unwrap_or_default();
            if !self.vis.same_module(name.1.start, &owner) {
                let file = self.vis.file_of(&owner);
                let mut d = Diag::new(name.1.clone(), format!("constant `{}` of `{of}` is private", name.0));
                d.label(format!("only code in `{file}` can use it"));
                d.help(format!("write `pub` before the constant in `{file}` to use it in other files"));
                self.errors.push(d);
            }
        }
        self.uses.push((ty.1.clone(), of.clone(), name.1.clone(), found.decl.clone()));
        self.of_type(found, of, of_args, own, &ty.1)
    }

    /// The constant `found` of the type `of<of_args>`; `own`: in a generic impl of the type itself.
    fn of_type(&mut self, found: Found, of: String, of_args: Vec<Spanned<TypeExpr>>, own: bool, at: &Span) -> Option<Use> {
        if let (None, Some(from)) = (&found.global, &found.from) {
            if self.known > 0 {
                if let Some(g) = self.for_type(from, &of, &of_args, found.of_trait.as_deref().unwrap_or_default()) {
                    return Some(Use::Global(g));
                }
            }
            if from.blanket {
                let mut this = type_of(&of, &of_args);
                this.1 = at.clone();
                return self.through(from, this);
            }
        }
        match (found.global, found.func) {
            // (the call also checks the type arguments: `Buffer<u8>::SIZE`)
            (Some(g), f) if self.known > 0 || own || of_args.is_empty() || f.is_none() => Some(Use::Global(g)),
            (_, Some(f)) => Some(Use::Of(f, of, of_args)),
            (Some(g), None) => Some(Use::Global(g)),
            (None, None) => None,
        }
    }

    /// `Player::LEN` where only a name can stand: a length, a type argument.
    fn length(&mut self, n: &mut String, span: &Span) {
        let Some((ty, c)) = n.rsplit_once("::") else { return };
        let (ty, c) = ((ty.to_string(), span.start..(span.start + ty.len()).min(span.end)), (c.to_string(), span.end.saturating_sub(c.len()).max(span.start)..span.end));
        self.known += 1;
        let found = match ty.0.split_once(SAME_MARK) {
            // `(Jan as Doctor)::SLOTS`
            Some((of, tr)) => {
                let this = (type_of(of, &[]).0, span.clone());
                *n = format!("({of} as {tr})::{}", c.0);
                self.of_trait(&(tr.to_string(), span.clone()), &[this], &c, &[], false)
            }
            None => self.find(&ty, &[], &c),
        };
        self.known -= 1;
        match found {
            Some(Use::Global(g)) => {
                self.used.entry(g.clone()).or_insert(span.clone());
                *n = g;
            }
            Some(Use::OfParam(_) | Use::Of(..) | Use::Func(..) | Use::Through(..)) => {
                let mut d = Diag::new(span.clone(), format!("the length `{n}` depends on a type parameter"));
                d.label("its value is known only when the type is");
                d.help("a length is a number, a `const`, or a number parameter (`<usize N>`), as in Rust");
                self.errors.push(d);
            }
            None => {}
        }
    }
}

impl Rewrite for Resolve<'_> {
    fn counts(&mut self, inside: bool) {
        if inside {
            self.known += 1;
        } else {
            self.known -= 1;
        }
    }

    fn generics(&mut self, g: &[GenericParam], wheres: &[WhereClause], inside: bool) {
        if inside {
            self.at.params.extend(g.iter().map(|p| p.name.0.clone()));
            self.at.bounds.extend(bounds(wheres));
        } else {
            self.at.bounds.truncate(self.at.bounds.len() - bounds(wheres).count());
            self.at.params.truncate(self.at.params.len() - g.len());
        }
    }

    fn ty(&mut self, t: &mut Spanned<TypeExpr>) {
        match &mut t.0 {
            TypeExpr::Array { len: Some((n, span)), calc: None, .. } => {
                let span = span.clone();
                self.length(n, &span);
            }
            TypeExpr::Generic { args, .. } => {
                for a in args {
                    let span = a.1.clone();
                    if let TypeExpr::Named { name, .. } = &mut a.0 {
                        // (`T::Item` is a type)
                        let concrete = name.rsplit_once("::").is_some_and(|(ty, c)| {
                            let first = ty.split("::").next().unwrap_or(ty);
                            !self.at.params.iter().any(|p| p == first) && (ty != "Self" || self.at.tr.is_none()) && !c.is_empty()
                        });
                        if concrete {
                            self.length(name, &span);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn expr(&mut self, e: &mut Spanned<Expr>) {
        // `(X as Trait)::f(...)`
        if let Expr::Call(f, args) = &mut e.0 {
            if let Expr::Path { ty, targs, name, fn_targs } = &mut f.0 {
                if name.0.ends_with(OF_TRAIT) {
                    let (ty, targs, name, fn_targs) = (ty.clone(), std::mem::take(targs), name.clone(), std::mem::take(fn_targs));
                    let targs_at = targs.first().map_or(f.1.clone(), |t| t.1.clone());
                    f.0 = match self.of_trait(&ty, &targs, &name, &fn_targs, true) {
                        Some(Use::Through(g, targs)) if g.ends_with(OF_TRAIT) => Expr::GenericFn { name: (g, name.1), targs },
                        Some(Use::Func(n, of, targs, fn_targs)) => {
                            let at = targs_at.clone();
                            let (method, end) = ((n, name.1.clone()), name.1.end..e.1.end);
                            e.0 = if self.t.enums.contains(&of) {
                                Expr::Variant { ty: (of, at), targs, variant: method, args: VariantArgs::Tuple(std::mem::take(args), end), fn_targs }
                            } else if self.t.structs.contains(&of) {
                                f.0 = Expr::Path { ty: (of, at), targs, name: method, fn_targs };
                                return;
                            } else {
                                Expr::MethodCall { recv: Box::new((Expr::Var(of), at)), method, targs: fn_targs, args: std::mem::take(args), path: true, of: None }
                            };
                            return;
                        }
                        // (a constant that holds a function)
                        Some(found) => {
                            self.put(f, found, ty, name);
                            return;
                        }
                        None => Expr::Undefined,
                    };
                    return;
                }
            }
        }
        if let Expr::Path { ty, targs, name, fn_targs } = &e.0 {
            if name.0.ends_with(OF_TRAIT) {
                let (ty, name) = (ty.clone(), name.clone());
                match self.of_trait(&ty, &targs.clone(), &name, &fn_targs.clone(), false) {
                    Some(found) => self.put(e, found, targs_first(e), name),
                    None => e.0 = Expr::Undefined,
                }
                return;
            }
        }
        let (ty, targs, name) = match &e.0 {
            Expr::Path { ty, targs, name, fn_targs } if fn_targs.is_empty() => (ty.clone(), targs.clone(), name.clone()),
            Expr::Variant { ty, targs, variant, args: VariantArgs::None, fn_targs } if fn_targs.is_empty() => (ty.clone(), targs.clone(), variant.clone()),
            _ => return,
        };
        let Some(found) = self.find(&ty, &targs, &name) else { return };
        self.put(e, found, ty, name);
    }
}

/// The type in `(X as Trait)::NAME`: its name and place.
fn targs_first(e: &Spanned<Expr>) -> Spanned<String> {
    match &e.0 {
        Expr::Path { targs, .. } if !targs.is_empty() => (type_expr_text(&targs[0].0), targs[0].1.clone()),
        _ => (String::new(), e.1.clone()),
    }
}

impl Resolve<'_> {
    /// Puts what was found in the place of the expression.
    fn put(&mut self, e: &mut Spanned<Expr>, found: Use, ty: Spanned<String>, name: Spanned<String>) {
        match &found {
            Use::Global(g) if !self.inside => {
                self.used.entry(g.clone()).or_insert(e.1.clone());
            }
            Use::Global(_) => {}
            _ => self.calls = true,
        }
        // (the parts get places inside the name: the tables of the checker go by places)
        e.0 = match found {
            Use::Global(g) => Expr::Var(g),
            Use::OfParam(f) => Expr::MethodCall { recv: Box::new((Expr::Var(ty.0), ty.1)), method: (f, name.1), targs: Vec::new(), args: Vec::new(), path: true, of: None },
            Use::Through(f, targs) => Expr::Call(Box::new((Expr::GenericFn { name: (f, name.1.clone()), targs }, ty.1)), Vec::new()),
            // `(Human as Pilot)::make` as a value
            Use::Func(n, of, targs, fn_targs) => {
                let name = (n, name.1.clone());
                if self.t.enums.contains(&of) {
                    Expr::Variant { ty: (of, ty.1), targs, variant: name, args: VariantArgs::None, fn_targs }
                } else {
                    Expr::Path { ty: (of, ty.1), targs, name, fn_targs }
                }
            }
            Use::Of(f, of, targs) => {
                let method = (f, name.1.clone());
                if self.t.enums.contains(&of) {
                    Expr::Variant { ty: (of, ty.1), targs, variant: method, args: VariantArgs::Tuple(Vec::new(), name.1.end..name.1.end), fn_targs: Vec::new() }
                } else if self.t.structs.contains(&of) {
                    let path = (Expr::Path { ty: (of, ty.1.clone()), targs, name: method, fn_targs: Vec::new() }, ty.1);
                    Expr::Call(Box::new(path), Vec::new())
                } else if crate::types::Type::from_name(&of).is_some() {
                    Expr::MethodCall { recv: Box::new((Expr::Var(of), ty.1)), method, targs: Vec::new(), args: Vec::new(), path: true, of: None }
                } else {
                    let mut d = Diag::new(e.1.clone(), format!("`{}::{}` cannot be used here yet", ty.0, plain_name(&method.0)));
                    d.label(format!("its value depends on a type parameter, and `Self` is `{of}`"));
                    d.help("write the value here, or let a generic function with `where T : ...` read `T::...`");
                    self.errors.push(d);
                    return;
                }
            }
        };
    }
}

/// The type `of<args>`.
fn type_of(of: &str, args: &[Spanned<TypeExpr>]) -> Spanned<TypeExpr> {
    let name = of.to_string();
    let t = if args.is_empty() { TypeExpr::Named { name, mark: Mode::Read, legacy: None } } else { TypeExpr::Generic { name, args: args.to_vec(), mark: Mode::Read } };
    (t, 0..0)
}

/// A type whose values are written the same way whatever `Self` is.
fn is_scalar(t: &TypeExpr) -> bool {
    matches!(t, TypeExpr::Named { name, .. } if crate::types::Type::from_name(name).is_some())
}

fn has(list: &[AssocConst], name: &str) -> bool {
    list.iter().any(|c| c.name.0 == name)
}

/// Lowers the constants of all `impl`s and traits.
pub fn apply(p: &mut Program) -> Vec<Diag> {
    if p.impls.iter().all(|i| i.consts.is_empty()) && p.traits.iter().all(|t| t.consts.is_empty()) {
        let mut any = AnyOfTrait(false);
        walk_program(&mut any, p);
        if !any.0 {
            return Vec::new();
        }
    }
    let mut errors = Vec::new();
    let enums: HashSet<String> = p.enums.iter().map(|e| e.name.0.clone()).collect();
    let aliases: HashMap<String, TypeExpr> = p.aliases.iter().map(|a| (a.name.0.clone(), a.target.0.clone())).collect();
    let mut t = Tables {
        consts: HashMap::default(),
        traits: p.traits.iter().map(|t| (plain_trait(&t.name.0).to_string(), t.consts.iter().map(|c| (c.name.0.clone(), c.name.1.clone())).collect())).collect(),
        supers: p.traits.iter().map(|t| (plain_trait(&t.name.0).to_string(), t.supers.iter().map(|s| s.0.clone()).collect())).collect(),
        blanket: HashMap::default(),
        decls: p.traits.iter().map(|t| (t.name.0.clone(), t.clone())).collect(),
        impl_args: HashMap::default(),
        impls: HashSet::default(),
        aliases,
        structs: p.structs.iter().map(|s| s.name.0.clone()).collect(),
        variants: p.enums.iter().flat_map(|e| e.variants.iter().map(|v| (e.name.0.clone(), v.name.0.clone()))).collect(),
        enums,
    };
    for i in &p.impls {
        let Some((tr, _)) = &i.trait_name else { continue };
        if i.generics.is_empty() || i.trait_args.is_empty() {
            t.impls.insert((i.target.0.clone(), variant_name(tr, &i.trait_args)));
        }
        if i.generics.is_empty() {
            t.impl_args.entry((i.target.0.clone(), tr.clone())).or_default().push(i.trait_args.clone());
        }
    }
    // The new globals, each with the place its value is written in and the types its names stand for.
    let mut globals: Vec<(GlobalDecl, Where, HashMap<String, TypeExpr>)> = Vec::new();
    let mut lowered = Lowered::default();
    let traits: Vec<TraitDecl> = p.traits.clone();

    // Traits: a function for every constant; a default value that is the same for
    // every type is kept in a global.
    let mut default_globals: HashMap<(String, String), String> = HashMap::default();
    for tr in &mut p.traits {
        let consts = std::mem::take(&mut tr.consts);
        let mut params: Vec<String> = tr.generics.iter().map(|g| g.name.0.clone()).chain(tr.assoc.iter().map(|a| a.0.clone())).collect();
        params.push("Self".to_string());
        repeated(&consts, &tr.methods, &mut errors);
        for c in consts {
            if let Some(s) = &c.pub_span {
                let mut d = Diag::new(s.clone(), "constants of a trait are public with the trait; `pub` is not written here");
                d.help("remove `pub`");
                errors.push(d);
            }
            let mut value = c.value.clone();
            if let Some(v) = c.value.clone().filter(|v| !depends(&c, v, &params)) {
                let g = global_name(&tr.name.0, &c.name.0, "");
                default_globals.insert((tr.name.0.clone(), c.name.0.clone()), g.clone());
                globals.push((global(&g, &c, v), Where::default(), HashMap::default()));
                value = Some((Expr::Var(g), c.name.1.clone()));
            }
            tr.methods.push(function(&c, fn_name(&c.name.0), value, &t.aliases, &mut p.lifetimes, &mut lowered));
        }
    }

    for imp in &mut p.impls {
        let consts = std::mem::take(&mut imp.consts);
        let generic = !imp.generics.is_empty();
        let mut params: Vec<String> = imp.generics.iter().map(|g| g.name.0.clone()).collect();
        let place = Where { imp: Some((imp.target.0.clone(), imp.target_args.clone(), generic)), tr: None, of: None, params: params.clone(), bounds: bounds(&imp.wheres).collect() };
        let target = imp.target.0.clone();
        let blanket = params.contains(&target);
        if generic {
            params.push("Self".to_string());
        }
        repeated(&consts, &imp.methods, &mut errors);
        let this = if imp.target_args.is_empty() { imp.target_type() } else { TypeExpr::Generic { name: target.clone(), args: imp.target_args.clone(), mark: Mode::Read } };
        let mut with = HashMap::from_iter([("Self".to_string(), this)]);
        let trait_name = imp.trait_name.clone();
        let decl = trait_name.as_ref().and_then(|n| traits.iter().find(|t| t.name.0 == n.0));
        let shown = trait_name.as_ref().map(|n| {
            let args: Vec<String> = imp.trait_args.iter().map(|a| type_expr_text(&a.0)).collect();
            format!("{}{}", plain_trait(&n.0), if args.is_empty() { String::new() } else { format!("<{}>", args.join(", ")) })
        });
        let more = shown.clone().unwrap_or_default();
        if let Some(tr) = decl {
            with.extend(tr.generics.iter().zip(&imp.trait_args).map(|(g, a)| (g.name.0.clone(), a.0.clone())));
            with.extend(imp.assoc.iter().map(|(a, x)| (a.0.clone(), x.0.clone())));
            let missing: Vec<&AssocConst> = tr.consts.iter().filter(|c| c.value.is_none() && !has(&consts, &c.name.0)).collect();
            if let Some(first) = missing.first() {
                let names: Vec<String> = missing.iter().map(|c| format!("`{}`", c.name.0)).collect();
                let mut d = Diag::new(imp.target.1.clone(), format!("`impl {}` needs a value for {} {}", shown.clone().unwrap_or_default(), if names.len() == 1 { "the constant" } else { "the constants" }, names.join(", ")));
                d.note(first.name.1.clone(), "declared here without a value");
                d.help(format!("add `const {} {} = ...;`", first.ty.0, first.name.0));
                errors.push(d);
            }
        }
        let from = |c: &AssocConst| {
            Rc::new(PerType {
                c: c.clone(),
                blanket,
                params: imp.generics.clone(),
                target_args: imp.target_args.clone(),
                target: target.clone(),
                tr: trait_name.as_ref().map(|t| t.0.clone()),
                trait_args: imp.trait_args.clone(),
                with: with.clone(),
            })
        };
        let mut cycle = Vec::new();
        let mut first = HashSet::default();
        for c in &consts {
            if !first.insert(c.name.0.clone()) {
                continue; // reported by `repeated`
            }
            let in_trait = decl.map(|t| has(&t.consts, &c.name.0));
            if in_trait == Some(false) {
                let tr = shown.clone().unwrap_or_default();
                let mut d = Diag::new(c.name.1.clone(), format!("trait `{tr}` has no constant `{}`", c.name.0));
                d.help(format!("declare it in the trait (`const {} {};`), or put it into an `impl {target} {{ ... }}` of its own", c.ty.0, c.name.0));
                errors.push(d);
                continue;
            }
            let Some(value) = c.value.clone() else {
                let mut d = Diag::new(c.name.1.clone(), format!("the constant `{}` needs a value", c.name.0));
                d.help(format!("write `const {} {} = ...;`; only a trait may leave the value to its `impl`s", c.ty.0, c.name.0));
                errors.push(d);
                continue;
            };
            let dependent = depends(c, &value, &params);
            if dependent {
                cycle.push((c.name.clone(), self_consts(&value)));
            }
            let name = (!dependent).then(|| global_name(&target, &c.name.0, &more));
            let mut body = value.clone();
            if let Some(g) = &name {
                globals.push((global(g, c, value), place.clone(), with.clone()));
                body = (Expr::Var(g.clone()), c.name.1.clone());
            }
            let func = (generic || trait_name.is_some()).then(|| variant_name(&fn_name(&c.name.0), &imp.trait_args));
            if let Some(f) = &func {
                imp.methods.push(function(c, f.clone(), Some(body), &t.aliases, &mut p.lifetimes, &mut lowered));
            }
            {
                let found = Found { decl: c.name.1.clone(), global: name, func, of_trait: shown.clone(), private: trait_name.is_none() && c.pub_span.is_none(), from: dependent.then(|| from(c)) };
                let list = if blanket { t.blanket.entry(c.name.0.clone()).or_default() } else { t.consts.entry(target.clone()).or_default().entry(c.name.0.clone()).or_default() };
                if let Some(other) = list.iter().find(|f| f.of_trait.is_none() && trait_name.is_none()) {
                    let mut d = Diag::new(c.name.1.clone(), format!("`{target}` has two constants `{}`", c.name.0));
                    d.note(other.decl.clone(), "the first one is here");
                    d.help("use a different name");
                    errors.push(d);
                }
                list.push(found);
            }
        }
        depends_on_itself(&cycle, &mut errors);
        // The constants the trait gives a value for.
        for c in decl.iter().flat_map(|t| &t.consts).filter(|c| c.value.is_some() && !has(&consts, &c.name.0)) {
            let tr = decl.map(|t| t.name.0.clone()).unwrap_or_default();
            let mut name = default_globals.get(&(tr, c.name.0.clone())).cloned();
            if let (None, false, true, Some(v)) = (&name, generic, is_scalar(&c.ty.0), &c.value) {
                // `Square::TWICE`: the value with `Self` = `Square`.
                let g = global_name(&target, &c.name.0, &more);
                let mut made = global(&g, c, v.clone());
                // (it belongs to the module of the `impl`)
                made.name.1 = imp.target.1.clone();
                globals.push((made, Where { of: trait_name.as_ref().map(|t| t.0.clone()), ..place.clone() }, with.clone()));
                name = Some(g);
            }
            let func = Some(variant_name(&fn_name(&c.name.0), &imp.trait_args));
            let list = if blanket { t.blanket.entry(c.name.0.clone()).or_default() } else { t.consts.entry(target.clone()).or_default().entry(c.name.0.clone()).or_default() };
            list.push(Found { decl: c.name.1.clone(), global: name, func, of_trait: shown.clone(), private: false, from: generic.then(|| from(c)) });
        }
    }

    // Every use, also in the new globals.
    let vis = p.vis.clone();
    let mut r = Resolve { t: &t, vis: &vis, at: Where::default(), known: 0, uses: Vec::new(), used: HashMap::default(), calls: false, inside: false, errors, more: Vec::new(), known_made: HashSet::default(), helpers: BTreeMap::new(), fns: BTreeMap::new(), chosen: HashMap::default() };
    p.aliases.iter_mut().for_each(|a| walk_ty(&mut r, &mut a.target));
    for s in &mut p.structs {
        r.at.params = s.generics.iter().map(|g| g.name.0.clone()).collect();
        walk_wheres(&mut r, &mut s.wheres);
        s.fields.iter_mut().for_each(|f| walk_ty(&mut r, &mut f.ty));
    }
    for e in &mut p.enums {
        r.at.params = e.generics.iter().map(|g| g.name.0.clone()).collect();
        walk_wheres(&mut r, &mut e.wheres);
        for v in &mut e.variants {
            match &mut v.data {
                VariantData::None => {}
                VariantData::Tuple(ts) => ts.iter_mut().for_each(|t| walk_ty(&mut r, t)),
                VariantData::Named(fs) => fs.iter_mut().for_each(|f| walk_ty(&mut r, &mut f.ty)),
            }
        }
    }
    r.at = Where::default();
    p.funcs.iter_mut().for_each(|f| walk_func(&mut r, f));
    for tr in &mut p.traits {
        r.at = Where { imp: None, tr: Some(tr.name.0.clone()), of: None, params: tr.generics.iter().map(|g| g.name.0.clone()).chain(tr.assoc.iter().map(|a| a.0.clone())).collect(), bounds: Vec::new() };
        for m in &mut tr.methods {
            r.inside = is_const_name(&m.func.name.0);
            walk_func(&mut r, &mut m.func);
        }
        r.inside = false;
    }
    for imp in &mut p.impls {
        r.at = Where { imp: Some((imp.target.0.clone(), imp.target_args.clone(), !imp.generics.is_empty())), tr: None, of: None, params: imp.generics.iter().map(|g| g.name.0.clone()).collect(), bounds: bounds(&imp.wheres).collect() };
        walk_wheres(&mut r, &mut imp.wheres);
        imp.trait_args.iter_mut().chain(&mut imp.target_args).chain(imp.assoc.iter_mut().map(|a| &mut a.1)).for_each(|t| walk_ty(&mut r, t));
        for m in &mut imp.methods {
            r.inside = is_const_name(&m.func.name.0);
            walk_func(&mut r, &mut m.func);
        }
        r.inside = false;
    }
    r.at = Where::default();
    r.known = 1;
    for g in &mut p.globals {
        if let Some(t) = &mut g.ty {
            walk_ty(&mut r, t);
        }
        if let Some(v) = &mut g.value {
            walk_expr(&mut r, v);
        }
    }
    r.inside = true;
    let mut globals = VecDeque::from(globals);
    while let Some((mut g, at, with)) = globals.pop_front() {
        r.at = at;
        lowered.made.insert(g.name.0.clone());
        let mut fill = Fill { with: &with, enums: &t.enums };
        if let Some(t) = &mut g.ty {
            walk_ty(&mut r, t);
            walk_ty(&mut fill, t);
        }
        if let Some(v) = &mut g.value {
            walk_expr(&mut r, v);
            walk_expr(&mut fill, v);
        }
        if let Some((m, _)) = vis.module_at(g.name.1.start) {
            p.vis.item_module.insert(g.name.0.clone(), m.to_string());
        }
        p.globals.push(g);
        globals.extend(r.more.drain(..));
    }
    for (name, (tr, c)) in std::mem::take(&mut r.helpers) {
        let Some(tr) = traits.iter().find(|t| t.name.0 == tr) else { continue };
        // (with the type as the trait writes it)
        let Some(c) = tr.consts.iter().find(|x| x.name.0 == c) else { continue };
        if let Some((m, _)) = vis.module_at(c.name.1.start) {
            p.vis.item_module.insert(name.clone(), m.to_string());
        }
        p.funcs.push(through_function(tr, c, name, &t, &mut p.lifetimes, &mut lowered));
    }
    for (name, (tr, f)) in std::mem::take(&mut r.fns) {
        let Some(tr) = p.traits.iter().find(|t| t.name.0 == tr) else { continue };
        let Some(m) = tr.methods.iter().find(|m| m.func.name.0 == f) else { continue };
        if let Some((m, _)) = vis.module_at(m.func.name.1.start) {
            p.vis.item_module.insert(name.clone(), m.to_string());
        }
        p.funcs.push(call_through(tr, &m.func, name, &t));
    }
    let mut errors = std::mem::take(&mut r.errors);
    lowered.uses = std::mem::take(&mut r.uses);
    lowered.used = std::mem::take(&mut r.used);
    lowered.chosen = std::mem::take(&mut r.chosen);
    lowered.calls = r.calls;
    p.consts = lowered;
    // (a trait with defaults for its parameters is declared twice, see trait_defaults.rs)
    let mut seen = HashSet::default();
    errors.retain(|d| seen.insert((d.span.start, d.span.end, d.msg.clone())));
    errors
}

/// Whether the constant is not the same for every type the names in `params` stand for.
fn depends(c: &AssocConst, value: &Spanned<Expr>, params: &[String]) -> bool {
    let mut names = Names::default();
    walk_ty(&mut names, &mut c.ty.clone());
    walk_expr(&mut names, &mut value.clone());
    params.iter().any(|p| names.0.contains(p))
}

/// The names `X` of `Self::X` in a value.
fn self_consts(value: &Spanned<Expr>) -> Vec<String> {
    struct Of(Vec<String>);
    impl Rewrite for Of {
        fn expr(&mut self, e: &mut Spanned<Expr>) {
            if let Expr::Path { ty, name, .. } = &e.0 {
                if ty.0 == "Self" {
                    self.0.push(name.0.clone());
                }
            }
        }
    }
    let mut of = Of(Vec::new());
    walk_expr(&mut of, &mut value.clone());
    of.0
}

/// Constants of one generic `impl` that need each other. (Those kept in globals are
/// checked with all the globals.)
fn depends_on_itself(consts: &[(Spanned<String>, Vec<String>)], errors: &mut Vec<Diag>) {
    for (name, needs) in consts {
        let mut todo: Vec<&String> = needs.iter().collect();
        let mut seen: HashSet<&String> = HashSet::default();
        while let Some(n) = todo.pop() {
            if *n == name.0 {
                let mut d = Diag::new(name.1.clone(), format!("the value of `{}` depends on itself", name.0));
                d.help("compute it from other values");
                errors.push(d);
                return;
            }
            if seen.insert(n) {
                todo.extend(consts.iter().find(|c| c.0 .0 == *n).into_iter().flat_map(|c| &c.1));
            }
        }
    }
}

/// Two constants, or a constant and a function, of one name in one block.
fn repeated(consts: &[AssocConst], methods: &[Method], errors: &mut Vec<Diag>) {
    for (i, c) in consts.iter().enumerate() {
        let other = consts[..i].iter().find(|o| o.name.0 == c.name.0).map(|o| &o.name.1).or_else(|| methods.iter().find(|m| base_method_name(&m.func.name.0) == c.name.0).map(|m| &m.func.name.1));
        if let Some(at) = other {
            let mut d = Diag::new(c.name.1.clone(), format!("`{}` is already declared here", c.name.0));
            d.note(at.clone(), "first declared here");
            d.help("use a different name");
            errors.push(d);
        }
    }
}

fn global(name: &str, c: &AssocConst, value: Spanned<Expr>) -> GlobalDecl {
    GlobalDecl { kind: GlobalKind::Const, ty: Some(c.ty.clone()), name: (name.to_string(), c.name.1.clone()), value: Some(value), bad: None, export: false, section: None }
}

/// `const T fn NAME<S>() where S : Trait { return S::NAME; }`
fn through_function(tr: &TraitDecl, c: &AssocConst, name: String, t: &Tables, lifetimes: &mut HashMap<(usize, usize), LtNote>, lowered: &mut Lowered) -> Func {
    let this = format!("Self{SAME_MARK}");
    let named = |name: String| TypeExpr::Named { name, mark: Mode::Read, legacy: None };
    let at = c.name.1.clone();
    let value = Expr::MethodCall { recv: Box::new((Expr::Var(this.clone()), at.clone())), method: (fn_name(&c.name.0), at.clone()), targs: Vec::new(), args: Vec::new(), path: true, of: None };
    let mut f = function(c, name, Some((value, at.clone())), &t.aliases, lifetimes, lowered).func;
    let mut with = HashMap::from_iter([("Self".to_string(), named(this.clone()))]);
    with.extend(tr.assoc.iter().map(|a| (a.0.clone(), named(format!("{this}::{}", a.0)))));
    walk_ty(&mut Fill { with: &with, enums: &t.enums }, &mut f.ret);
    let args = tr.generics.iter().map(|g| (named(g.name.0.clone()), g.name.1.clone())).collect();
    f.wheres = vec![WhereClause { param: (this.clone(), at.clone()), traits: vec![(tr.name.0.clone(), at.clone())], trait_args: vec![args], lts: vec![Vec::new()], assoc: vec![Vec::new()] }];
    f.generics = std::iter::once(GenericParam { name: (this, at), const_ty: None, pack: false, default: None }).chain(tr.generics.iter().cloned().map(|g| GenericParam { default: None, ..g })).collect();
    f
}

/// `own S fn make<S>(i32 x) where S : Pilot { return S::make(x); }` for `(X as Pilot)::make(5)`.
fn call_through(tr: &TraitDecl, f: &Func, name: String, t: &Tables) -> Func {
    let this = format!("Self{SAME_MARK}");
    let named = |name: String| TypeExpr::Named { name, mark: Mode::Read, legacy: None };
    let at = f.name.1.clone();
    let var = |p: &Param| {
        let n = (p.name.0.clone(), p.name.1.clone());
        let e = match (p.pack, p.mode) {
            (true, Mode::Mut) => Expr::MutOf(Box::new((Expr::Spread(n.0), n.1.clone()))),
            (true, _) => Expr::Spread(n.0),
            (_, Mode::Own) => Expr::Own(Box::new((Expr::Var(n.0), n.1.clone()))),
            (_, Mode::Mut) => Expr::MutRef(Place { root: n.clone(), path: Vec::new() }),
            (_, Mode::Read) => Expr::Var(n.0),
        };
        (e, n.1)
    };
    let own = f.generics.iter().filter(|g| !g.pack).map(|g| (named(g.name.0.clone()), g.name.1.clone())).collect();
    let call = Expr::MethodCall { recv: Box::new((Expr::Var(this.clone()), at.clone())), method: (f.name.0.clone(), at.clone()), targs: own, args: f.params.iter().map(var).collect(), path: true, of: None };
    let mut value = (call, at.clone());
    let mut out = f.clone();
    let mut with = HashMap::from_iter([("Self".to_string(), named(this.clone()))]);
    with.extend(tr.assoc.iter().map(|a| (a.0.clone(), named(format!("{this}::{}", a.0)))));
    out.name = (name, at.clone());
    out.checks = Vec::new();
    out.body = Vec::new();
    walk_func(&mut Fill { with: &with, enums: &t.enums }, &mut out);
    let lends = matches!(&out.ret.0, TypeExpr::Named { mark: Mode::Mut, .. } | TypeExpr::Generic { mark: Mode::Mut, .. } | TypeExpr::Tuple { mark: Mode::Mut, .. } | TypeExpr::Array { mark: Mode::Mut, .. });
    if lends {
        value = (Expr::MutOf(Box::new(value)), at.clone());
    }
    let nothing = matches!(&out.ret.0, TypeExpr::Named { name, .. } if name == "void");
    let stmt = (if nothing { Stmt::Expr(value) } else { Stmt::Return(Some(value)) }, at.clone());
    out.body = if f.is_unsafe { vec![(Stmt::Unsafe(vec![stmt]), at.clone())] } else { vec![stmt] };
    let args = tr.generics.iter().map(|g| (named(g.name.0.clone()), g.name.1.clone())).collect();
    out.wheres.insert(0, WhereClause { param: (this.clone(), at.clone()), traits: vec![(tr.name.0.clone(), at.clone())], trait_args: vec![args], lts: vec![tr.lts.clone()], assoc: vec![Vec::new()] });
    let first = std::iter::once(GenericParam { name: (this, at), const_ty: None, pack: false, default: None });
    out.generics = first.chain(tr.generics.iter().cloned().map(|g| GenericParam { default: None, ..g })).chain(out.generics).collect();
    out
}

/// `const own T fn NAME() { return value; }`
fn function(c: &AssocConst, name: String, value: Option<Spanned<Expr>>, aliases: &HashMap<String, TypeExpr>, lifetimes: &mut HashMap<(usize, usize), LtNote>, lowered: &mut Lowered) -> Method {
    let mut ret = c.ty.clone();
    let key = |s: &Span| (s.start, s.end);
    // What the type is behind its aliases.
    let mut shape = &c.ty.0;
    for _ in 0..16 {
        match shape {
            TypeExpr::Named { name, .. } if aliases.contains_key(name) => shape = &aliases[name],
            _ => break,
        }
    }
    let forever = |on: Option<String>| LtNote { names: vec![("static".to_string(), c.name.1.clone())], on };
    match shape {
        // A value that borrows holds something that lives as long as the program.
        TypeExpr::Array { len: None, .. } => {
            let at = c.ty.1.start..c.name.1.start;
            lifetimes.insert(key(&at), forever(None));
            ret = (TypeExpr::Ptr { elem: Box::new(c.ty.clone()), writable: false, amp: true, mark: Mode::Read, old: None }, at);
        }
        TypeExpr::Ptr { amp: true, .. } => {
            lifetimes.entry(key(&c.ty.1)).or_insert(forever(None));
        }
        TypeExpr::Named { name, .. } if name == "string" => {
            lifetimes.entry(key(&c.ty.1)).or_insert(forever(Some("string".to_string())));
        }
        TypeExpr::Named { .. } | TypeExpr::Generic { .. } | TypeExpr::Tuple { .. } | TypeExpr::Array { .. } => {
            if let TypeExpr::Named { mark, .. } | TypeExpr::Generic { mark, .. } | TypeExpr::Tuple { mark, .. } | TypeExpr::Array { mark, .. } = &mut ret.0 {
                *mark = Mode::Own;
            }
            lowered.rets.insert(key(&ret.1));
        }
        TypeExpr::Ptr { .. } | TypeExpr::Func { .. } | TypeExpr::Lifetime { .. } | TypeExpr::Value { .. } => {}
    }
    let at = c.name.1.clone();
    Method {
        receiver: None,
        has_body: value.is_some(),
        is_extern: false,
        pub_span: None,
        func: Func {
            is_const: true,
            by_move: false,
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
            name: (name, at.clone()),
            this_lt: None,
            this_amp: false,
            generics: Vec::new(),
            params: Vec::new(),
            wheres: Vec::new(),
            contracts: Contracts::default(),
            trusted: None,
            checks: Vec::new(),
            body: value.into_iter().map(|v| (Stmt::Return(Some(v)), at.clone())).collect(),
        },
    }
}

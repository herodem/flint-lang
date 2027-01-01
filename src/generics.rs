//! Generics in the checker: type parameters (`T`), constant parameters
//! (`i32 N`), traits and `where` constraints.
//!
//! Generic code is checked once, at its definition, with every type parameter
//! standing for "any type that has the traits in its `where`" (as in Rust).
//! A use (`max(3, 7)`, `Pair<i32, string>`) only finds the arguments, checks
//! that they have the required traits and puts them into the signature.
//! Conceptually every use gets its own compiled copy (monomorphization); the
//! interpreter runs the one checked body and behaves exactly like such a copy.

use super::*;
use crate::types::{
    size_param,
    SEND, STATIC, SYNC,
    add_impl_rule, const_param, enum_instance_of, enum_is_copy, implements, instance_of, len_param, param_bounds, param_name,
    register_const_param, register_param, set_enum_instance, set_instance, set_param_bounds, GArg, PARAM_LEN,
};

/// The built-in traits, in the order they are listed in messages.

/// A parameter of a generic function, struct or `impl`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum GP {
    /// A type parameter (number for `register_param`).
    Type(usize),
    /// A constant parameter such as `i32 N` (number for `register_const_param`).
    Const(usize),
}

/// What a name means inside generic code.
#[derive(Clone, Copy, Debug)]
pub(super) enum GScope {
    /// A type: a type parameter, or `Self` inside `impl`.
    Type(Type),
    /// A constant parameter.
    Const(usize),
}

/// Values for parameters: types for type parameters, lengths for constant ones.
#[derive(Clone, Default, Debug)]
pub(super) struct Env {
    pub types: HashMap<usize, Type>,
    pub lens: HashMap<usize, usize>,
}

/// A generic function (or a function of a generic `impl` without `this`).
#[derive(Clone)]
pub(super) struct GenericFn {
    pub params: Vec<(String, GP)>,
    pub scope: HashMap<String, GScope>,
    pub sig: Vec<Ty>,
    pub ret: Ty,
}

#[derive(Clone)]
pub(super) struct GenericStruct {
    pub template: usize,
    pub params: Vec<(String, GP)>,
    pub scope: HashMap<String, GScope>,
    /// For every constant parameter: the field whose array length it is.
    pub const_fields: Vec<(usize, usize)>,
    /// Parameters on which a method of the struct calls functions without `this`
    /// (see `static_params`).
    pub statics: HashSet<usize>,
}

/// The parameters of generic structs (by the name of the struct and the position) that
/// have a trait with a function without `this` in an impl with methods: `T::make()` in a
/// method of `struct Maker<T> { }` needs the type, though no field says it.
pub(super) fn static_params(program: &Program) -> HashSet<(String, usize)> {
    let mut traits: HashSet<&str> = program.traits.iter().filter(|t| t.methods.iter().any(|m| m.receiver.is_none())).map(|t| t.name.0.as_str()).collect();
    // (`trait Shape : Default`)
    while program.traits.iter().any(|t| t.supers.iter().any(|s| traits.contains(s.0.as_str())) && traits.insert(&t.name.0)) {}
    let mut out = HashSet::default();
    for imp in program.impls.iter().filter(|i| i.methods.iter().any(|m| m.receiver.is_some())) {
        for (k, arg) in imp.target_args.iter().enumerate() {
            let TypeExpr::Named { name, .. } = &arg.0 else { continue };
            if imp.wheres.iter().any(|w| w.param.0 == *name && w.traits.iter().any(|t| traits.contains(t.0.as_str()))) {
                out.insert((imp.target.0.clone(), k));
            }
        }
    }
    out
}

/// A trait an associated type must have, with the types in terms of the trait's
/// `Self` and type parameters.
#[derive(Clone)]
pub(super) struct AssocBound {
    /// The associated type (`IntoIter`).
    name: String,
    tr: String,
    args: Vec<Type>,
    /// Trait, name and type (`Iterator`, `Item`, `Self::Item`).
    assoc: Vec<(String, String, Type)>,
}

pub(super) struct TraitInfo {
    /// The type parameter `Self` stands for in the method headers.
    pub self_param: usize,
    pub methods: Vec<(String, MethodSig)>,
    /// The methods that have a default body.
    pub defaults: HashSet<String>,
    pub span: Option<Span>,
    /// The type parameters of a generic trait (`Convert<T>`).
    pub params: Vec<(String, usize)>,
    /// The default types of all the parameters (`[Self]` for `Equatable<T = Self>`), or empty.
    pub default_args: Vec<Type>,
    /// `type Output;`: the associated types.
    pub assoc: Vec<String>,
    /// `type IntoIter : Iterator<Item = Item>;`: the traits of the associated types.
    pub assoc_bounds: Vec<AssocBound>,
    /// `trait DerefMut : Deref`: the supertraits.
    pub supers: Vec<String>,
    pub is_unsafe: bool,
    /// Methods with type parameters of their own (`void fn hash<H>(this, mut H state) where H : Hasher`).
    pub method_generics: HashMap<String, Vec<(String, GP)>>,
}

/// A generic enum such as `Option<T>` or `Tree<T>`.
#[derive(Clone)]
pub(super) struct GenericEnum {
    pub template: usize,
    pub params: Vec<(String, GP)>,
    pub scope: HashMap<String, GScope>,
}

#[derive(Clone)]
pub(super) struct ImplInfo {
    /// The target as written, with its full name (`std::heap::List`, `T[]`):
    /// the first part of the names of its methods.
    pub owner: String,
    /// The key of the struct or enum in the method tables (`type_key` of its template).
    pub template: usize,
    /// The type of `this` / `Self` (`Pair<T>` with the impl's own `T`).
    pub self_ty: Type,
    pub params: Vec<(String, GP)>,
    pub scope: HashMap<String, GScope>,
    /// Parameters that only the trait's arguments use (`Q` of
    /// `impl<K, V, Q> Index<Q> for HashMap<K, V>`): every method of the impl
    /// gets them as type parameters of its own, chosen at each call (like Rust).
    pub extra: Vec<(String, GP)>,
    pub extra_scope: HashMap<String, GScope>,
    /// Their `where` about the type's parameters (`K : Borrow<Q>`), as for a method.
    pub extra_outer: Vec<(usize, String, Vec<Type>)>,
}

fn is_result(t: &TypeExpr) -> bool {
    matches!(t, TypeExpr::Generic { name, .. } if name == "Result")
}

/// What `impl_header` finds about an `impl` for a tuple type or a `Result`.
struct TupleHeader {
    key: usize,
    params: Vec<(String, GP)>,
    scope: HashMap<String, GScope>,
    self_ty: Type,
    extra: Vec<(String, GP)>,
    extra_scope: HashMap<String, GScope>,
    extra_outer: Vec<(usize, String, Vec<Type>)>,
}

/// Whether the type written `t` names `name` (as a whole word: `Q` in `List<Q>`).
pub(super) fn type_mentions(t: &TypeExpr, name: &str) -> bool {
    mentions_name(t, name)
}

/// Whether the type written `t` names `name` (as a whole word: `Q` in `List<Q>`).
fn mentions_name(t: &TypeExpr, name: &str) -> bool {
    type_expr_text(t).split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w == name)
}

/// The empty value of a type as the interpreter keeps it: places without a value.
#[derive(Clone, Debug)]
pub enum EmptyShape {
    Empty,
    /// The struct's name (without type arguments), its fields, and what is kept after them (`struct_targs`).
    Struct(String, Vec<EmptyShape>, Vec<ConstArg>),
    Tuple(Vec<EmptyShape>),
    Array(ConstArg, Box<EmptyShape>),
}

/// The value of a constant parameter passed to a call, as the interpreter needs it.
#[derive(Clone, Debug)]
pub enum ConstArg {
    Value(i128),
    /// The constant parameter of the calling function with this name.
    Param(String),
    /// A type made of type parameters of the calling function (`(T, i32)`): its name,
    /// the type parameters and the number parameters in it.
    Type(String, Vec<String>, Vec<String>),
}

/// Whether two types are made from the same generic struct (`Range<usize>`, `Range<i32>`).
pub(crate) fn same_template(a: Type, b: Type) -> bool {
    match (a, b) {
        (Type::Struct(x), Type::Struct(y)) => match (instance_of(x), instance_of(y)) {
            (Some(i), Some(j)) => i.0 == j.0,
            _ => false,
        },
        _ => false,
    }
}

fn garg_of(gp: GP) -> GArg {
    match gp {
        GP::Type(p) => GArg::Type(Type::Param(p)),
        GP::Const(c) => GArg::Len(PARAM_LEN + c),
    }
}

/// `<T, U>` as text, for messages.
fn params_text(params: &[(String, GP)]) -> String {
    let names: Vec<String> = params
        .iter()
        .map(|(n, gp)| match gp {
            GP::Type(_) => n.clone(),
            GP::Const(c) => format!("{} {n}", const_param(*c).1),
        })
        .collect();
    format!("<{}>", names.join(", "))
}

impl Checker<'_> {
    // ----- declarations ------------------------------------------------------

    /// The names of the declared traits (the traits of the language are in std/core.fl).
    pub(super) fn declare_traits(&mut self, program: &Program) {
        for t in &program.traits {
            let (name, span) = &t.name;
            if Type::from_name(name).is_some() {
                self.err(span, format!("`{name}` is a built-in type and cannot be the name of a trait"));
                continue;
            }
            if let Some(first) = self.traits.get(name) {
                match &first.span {
                    None => {
                        self.err(span, format!("`{name}` is a built-in trait and cannot be redefined"))
                            .help("built-in traits: `Comparable`, `Equatable`, `Printable`, `Copy`");
                    }
                    Some(first) => {
                        let first = first.clone();
                        self.err(span, format!("trait `{name}` is defined more than once"))
                            .note(first, "first defined here");
                    }
                }
                continue;
            }
            let self_param = register_param("Self");
            set_param_bounds(self_param, vec![name.clone()]);
            let mut tparams: Vec<(String, usize)> = Vec::new();
            for g in &t.generics {
                if g.const_ty.is_some() {
                    self.err(&g.name.1, "a trait can only have type parameters");
                    continue;
                }
                if g.name.0 == "Self" || tparams.iter().any(|(n, _)| *n == g.name.0) {
                    self.err(&g.name.1, format!("type parameter `{}` is declared twice", g.name.0));
                    continue;
                }
                tparams.push((g.name.0.clone(), register_param(&g.name.0)));
            }
            let mut assoc: Vec<String> = Vec::new();
            for (a, aspan) in &t.assoc {
                if assoc.contains(a) || tparams.iter().any(|(n, _)| n == a) {
                    self.err(aspan, format!("`{a}` is declared twice in trait `{name}`"));
                    continue;
                }
                assoc.push(a.clone());
            }
            self.traits.insert(name.clone(), TraitInfo { self_param, methods: Vec::new(), defaults: HashSet::default(), span: Some(span.clone()), params: tparams, default_args: Vec::new(), assoc, assoc_bounds: Vec::new(), supers: t.supers.iter().map(|s| s.0.clone()).collect(), method_generics: HashMap::default(), is_unsafe: t.is_unsafe });
        }
    }

    /// A trait and all its supertraits (`DerefMut` → `[DerefMut, Deref]`).
    pub(super) fn with_supers(&self, tr: &str) -> Vec<String> {
        let mut out = vec![tr.to_string()];
        let mut i = 0;
        while i < out.len() {
            for s in self.traits.get(&out[i]).map(|t| t.supers.clone()).unwrap_or_default() {
                if !out.contains(&s) {
                    out.push(s);
                }
            }
            i += 1;
        }
        out
    }

    /// Resolves the method headers of the declared traits (`Self` is the type
    /// that implements the trait).
    pub(super) fn collect_trait_methods(&mut self, program: &Program) {
        for t in &program.traits {
            for (s, sspan) in &t.supers {
                if !self.traits.contains_key(s) {
                    self.err(sspan, format!("cannot find trait `{s}`"));
                } else if self.with_supers(s).contains(&t.name.0) {
                    self.err(sspan, format!("trait `{}` cannot need itself (through `{s}`)", t.name.0));
                }
            }
            if let Some(info) = self.traits.get(&t.name.0) {
                if info.span.as_ref() == Some(&t.name.1) {
                    let sp = info.self_param;
                    let all = self.with_supers(&t.name.0);
                    set_param_bounds(sp, all);
                }
            }
        }
        self.collect_assoc_bounds(program);
        for t in &program.traits {
            let Some(info) = self.traits.get(&t.name.0) else { continue };
            if info.span.as_ref() != Some(&t.name.1) || !info.methods.is_empty() {
                continue; // a duplicate or a built-in name
            }
            let self_param = info.self_param;
            let tparams = info.params.clone();
            if self.struct_ids.contains_key(&t.name.0) || self.enum_ids.contains_key(&t.name.0) {
                self.err(&t.name.1, format!("`{}` is already the name of a type", t.name.0));
            }
            let mut scope = HashMap::default();
            scope.insert("Self".to_string(), GScope::Type(Type::Param(self_param)));
            for (n, p) in &tparams {
                scope.insert(n.clone(), GScope::Type(Type::Param(*p)));
            }
            // `Output` (also `Self::Output`) in the trait: the type each impl names
            // (also those of its supertraits: `Target` in `DerefMut : Deref`).
            for tr in self.with_supers(&t.name.0).into_iter().rev() {
                let assoc = self.traits.get(&tr).map(|x| x.assoc.clone()).unwrap_or_default();
                for a in &assoc {
                    let p = self.projected(self_param, &tr, a);
                    scope.insert(a.clone(), GScope::Type(p));
                }
            }
            self.generic_scope.push(scope);
            let mut methods: Vec<(String, MethodSig)> = Vec::new();
            let mut defaults = HashSet::default();
            let mut method_generics = HashMap::default();
            for m in &t.methods {
                let (name, span) = &m.func.name;
                // `void fn hash<H>(this, mut H state) where H : Hasher`: type parameters of the method (like Rust).
                let mut own_scope = None;
                if !m.func.generics.is_empty() {
                    let (gp, scope) = self.make_generic_params(&m.func.generics, &m.func.wheres, &[], "method");
                    method_generics.insert(name.clone(), gp);
                    own_scope = Some(scope);
                } else if !m.func.wheres.is_empty() {
                    self.err(span, "`where` on a method of a trait needs type parameters of the method: `fn name<H>(...) where H : Trait`");
                }
                if methods.iter().any(|(n, _)| n == name) {
                    self.err(span, format!("trait `{}` already has a method `{name}`", t.name.0));
                    continue;
                }
                if BUILTIN_METHODS.contains(&name.as_str()) && t.name.0 != "std::core::Clone" {
                    self.err(span, format!("`{name}` is a built-in method of every type and cannot be redefined"));
                    continue;
                }
                if let Some(sc) = &own_scope {
                    self.generic_scope.push(sc.clone());
                }
                let mkey = format!("{}::{name}", t.name.0);
                if !self.check_pack_decl(&m.func, &mkey) {
                    if own_scope.is_some() {
                        self.generic_scope.pop();
                    }
                    continue;
                }
                let (params, ret) = self.resolve_signature(&m.func);
                self.check_const_params(&m.func, &mkey, &params);
                if own_scope.is_some() {
                    self.generic_scope.pop();
                }
                let receiver = m.receiver.as_ref().map(|r| r.0);
                if m.has_body {
                    defaults.insert(name.clone());
                    self.fn_types.insert(format!("{}::{name}", t.name.0), Ty::unknown());
                }
                methods.push((name.clone(), MethodSig { receiver, params, ret }));
            }
            self.generic_scope.pop();
            let info = self.traits.get_mut(&t.name.0).unwrap();
            info.methods = methods;
            info.defaults = defaults;
            info.method_generics = method_generics;
        }
    }

    /// `Self`, the parameters and the associated types of a trait.
    fn trait_scope(&mut self, name: &str) -> HashMap<String, GScope> {
        let mut scope = HashMap::default();
        let Some(info) = self.traits.get(name) else { return scope };
        let self_param = info.self_param;
        scope.insert("Self".to_string(), GScope::Type(Type::Param(self_param)));
        for (n, p) in &info.params {
            scope.insert(n.clone(), GScope::Type(Type::Param(*p)));
        }
        for tr in self.with_supers(name).into_iter().rev() {
            for a in self.traits.get(&tr).map(|x| x.assoc.clone()).unwrap_or_default() {
                let p = self.projection(self_param, &tr, &a);
                scope.insert(a, GScope::Type(Type::Param(p)));
            }
        }
        scope
    }

    /// The default types of the parameters of traits (`trait Equatable<T = Self>`).
    fn collect_default_args(&mut self, program: &Program) {
        for t in program.traits.iter().filter(|t| crate::types::plain_trait(&t.name.0).is_some()) {
            if self.traits.get(&t.name.0).is_none_or(|i| i.span.as_ref() != Some(&t.name.1)) {
                continue;
            }
            let scope = self.trait_scope(&t.name.0);
            self.generic_scope.push(scope);
            let args = t.generics.iter().filter_map(|g| g.default.as_ref()).map(|d| self.resolve_type(d, false, false).map(|t| t.base).unwrap_or(Type::Unknown)).collect();
            self.traits.get_mut(&t.name.0).unwrap().default_args = args;
            self.generic_scope.pop();
        }
    }

    /// `type IntoIter : Iterator<Item = Item>;` of every trait.
    fn collect_assoc_bounds(&mut self, program: &Program) {
        for t in &program.traits {
            let Some(info) = self.traits.get(&t.name.0) else { continue };
            if info.span.as_ref() != Some(&t.name.1) || t.assoc_bounds.is_empty() {
                continue;
            }
            let scope = self.trait_scope(&t.name.0);
            self.generic_scope.push(scope);
            let mut found = Vec::new();
            for w in &t.assoc_bounds {
                for (k, (tr, tspan)) in w.traits.iter().enumerate() {
                    // `type Error : Error, 'static;`: the type borrows nothing that may end.
                    if tr == STATIC {
                        found.push(AssocBound { name: w.param.0.clone(), tr: tr.clone(), args: Vec::new(), assoc: Vec::new() });
                        continue;
                    }
                    let Some(want) = self.traits.get(tr).map(|x| x.params.len()) else {
                        self.err(tspan, format!("cannot find trait `{tr}`"));
                        continue;
                    };
                    if crate::types::fn_trait(tr).is_some() {
                        self.err(tspan, "an associated type cannot ask for this (yet)");
                        continue;
                    }
                    if w.trait_args[k].len() != want {
                        self.err(tspan, format!("trait `{tr}` needs {want} type argument(s)"));
                        continue;
                    }
                    let args = w.trait_args[k].iter().map(|a| self.resolve_type(a, false, false).map(|t| t.base).unwrap_or(Type::Unknown)).collect();
                    let assoc = self.resolve_assoc_args(tr, &w.assoc[k]);
                    found.push(AssocBound { name: w.param.0.clone(), tr: tr.clone(), args, assoc });
                }
            }
            self.generic_scope.pop();
            self.traits.get_mut(&t.name.0).unwrap().assoc_bounds = found;
        }
        // Those met before (`I::IntoIter` in a field of a struct).
        for (p, key) in self.projections.clone() {
            self.bound_projection(p, &key.0, &key.1, &key.2);
        }
    }

    /// `Item = T` of `Iterator<Item = T>`: the trait that has the type (a supertrait may), its name and type.
    fn resolve_assoc_args(&mut self, tr: &str, given: &[(Spanned<String>, Spanned<TypeExpr>)]) -> Vec<(String, String, Type)> {
        let mut out: Vec<(String, String, Type)> = Vec::new();
        for ((a, aspan), te) in given {
            let owner = self.with_supers(tr).into_iter().find(|s| self.traits.get(s).is_some_and(|t| t.assoc.contains(a)));
            let Some(owner) = owner else {
                self.err(aspan, format!("trait `{tr}` has no associated type `{a}`"));
                continue;
            };
            if out.iter().any(|x| x.1 == *a) {
                self.err(aspan, format!("`{a}` is given twice"));
                continue;
            }
            let t = self.resolve_type(te, false, false).map(|t| t.base).unwrap_or(Type::Unknown);
            out.push((owner, a.clone(), t));
        }
        out
    }

    /// Gives the parameter `p`, which stands for `base::name`, the traits its trait asks for.
    fn bound_projection(&mut self, p: usize, base: &usize, tr: &str, name: &str) {
        let Some(info) = self.traits.get(tr) else { return };
        let wants: Vec<AssocBound> = info.assoc_bounds.iter().filter(|b| b.name == name).cloned().collect();
        if wants.is_empty() {
            return;
        }
        let mut env = Env::default();
        if info.self_param != *base {
            env.types.insert(info.self_param, Type::Param(*base));
            if let Some(args) = self.bound_args.get(&(*base, tr.to_string())) {
                for ((_, tp), a) in info.params.iter().zip(args) {
                    env.types.insert(*tp, *a);
                }
            }
        }
        let mut bounds = param_bounds(p);
        for w in &wants {
            for s in self.with_supers(&w.tr) {
                if !bounds.contains(&s) {
                    bounds.push(s);
                }
            }
        }
        set_param_bounds(p, bounds);
        for w in wants {
            if !w.args.is_empty() {
                let args = w.args.iter().map(|a| self.subst_type(*a, &env)).collect();
                self.bound_args.entry((p, w.tr.clone())).or_insert(args);
            }
            for (owner, a, t) in w.assoc {
                let t = self.subst_type(t, &env);
                self.bound_assoc.entry((p, owner, a)).or_insert(t);
            }
        }
    }

    /// The first associated type a bound of `p` asks for that `t` has otherwise:
    /// trait, name, what `t` has and what is wanted.
    fn wrong_assoc(&mut self, p: usize, t: Type, env: &Env) -> Option<(String, String, Type, Type)> {
        let mut wants: Vec<_> = self.bound_assoc.iter().filter(|(k, _)| k.0 == p).map(|(k, w)| (k.1.clone(), k.2.clone(), *w)).collect();
        wants.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        for (tr, name, want) in wants {
            let want = self.subst_type(want, env);
            let args: Option<Vec<Type>> = self.bound_args.get(&(p, tr.clone())).cloned().map(|v| v.iter().map(|a| self.subst_type(*a, env)).collect());
            let Some(have) = self.assoc_type_for(t, &tr, &name, args.as_deref()) else { continue };
            if have != want && have != Type::Unknown && want != Type::Unknown {
                return Some((tr, name, have, want));
            }
        }
        None
    }

    /// The types a trait's method headers use, for a call through a bound of `p`.
    pub(super) fn trait_method_env(&self, p: usize, name: &str) -> Env {
        let mut env = Env::default();
        for b in param_bounds(p) {
            let Some(tr) = self.traits.get(&b).filter(|t| t.methods.iter().any(|(n, _)| n == name)) else { continue };
            env.types.insert(tr.self_param, Type::Param(p));
            for ((_, tp), a) in tr.params.iter().zip(self.bound_args.get(&(p, b.clone())).into_iter().flatten()) {
                env.types.insert(*tp, *a);
            }
            break;
        }
        env
    }

    /// Creates the parameters `<T, i32 N>` with the traits from `where`.
    /// `inherited` gives traits every parameter has anyway (by position).
    pub(super) fn make_generic_params(
        &mut self,
        generics: &[GenericParam],
        wheres: &[WhereClause],
        inherited: &[Vec<String>],
        what: &str,
    ) -> (Vec<(String, GP)>, HashMap<String, GScope>) {
        let mut params: Vec<(String, GP)> = Vec::new();
        let mut scope = HashMap::default();
        for (i, g) in generics.iter().enumerate() {
            let (name, span) = &g.name;
            if params.iter().any(|(n, _)| n == name) {
                self.err(span, format!("type parameter `{name}` is declared twice"));
                continue;
            }
            if Type::from_name(name).is_some() {
                self.err(span, format!("`{name}` is a built-in type and cannot be the name of a parameter"))
                    .help("type parameters are usually one capital letter: `T`, `K`, `V`");
            } else if (self.struct_ids.contains_key(name) || self.enum_ids.contains_key(name) || self.alias_decls.contains_key(name))
                // a type of the main file (its names have no module) clashes only in the main file
                && (name.contains("::") || self.vis.files.iter().find(|(r, _, _)| r.contains(&span.start)).is_none_or(|f| f.1.is_empty()))
            {
                self.err(span, format!("`{name}` is already the name of a type"))
                    .help("type parameters are usually one capital letter: `T`, `K`, `V`");
            } else if self.traits.contains_key(name) {
                self.err(span, format!("`{name}` is the name of a trait"))
                    .help(format!("to require it, write `<T>` and `where T : {name}`"));
            }
            let gp = match &g.const_ty {
                Some((tname, tspan)) => {
                    let t = match Type::from_name(tname) {
                        Some(t) if t.is_int() => t,
                        _ => {
                            self.err(tspan, format!("a constant parameter must have an integer type, not `{tname}`"))
                                .help(format!("e.g. `i32 {name}`"));
                            Type::I32
                        }
                    };
                    GP::Const(register_const_param(name, t))
                }
                None => {
                    let p = register_param(name);
                    if let Some(b) = inherited.get(i) {
                        set_param_bounds(p, b.clone());
                    }
                    GP::Type(p)
                }
            };
            scope.insert(
                name.clone(),
                match gp {
                    GP::Type(p) => GScope::Type(Type::Param(p)),
                    GP::Const(c) => GScope::Const(c),
                },
            );
            params.push((name.clone(), gp));
        }
        // `where T::Output : Printable` after the clauses of `T` itself.
        let mut ordered: Vec<&WhereClause> = wheres.iter().filter(|w| !w.param.0.contains("::")).collect();
        ordered.extend(wheres.iter().filter(|w| w.param.0.contains("::")));
        // `Iterator<Item = B::Item>` after the traits of all the parameters are known.
        let mut late: Vec<(usize, &Spanned<String>, &[(Spanned<String>, Spanned<TypeExpr>)])> = Vec::new();
        let flush = |c: &mut Self, late: &mut Vec<(usize, &Spanned<String>, &[(Spanned<String>, Spanned<TypeExpr>)])>| {
            for (p, (tr, tspan), given) in late.drain(..) {
                c.generic_scope.push(scope.clone());
                let found = c.resolve_assoc_args(tr, given);
                c.generic_scope.pop();
                for (owner, a, t) in found {
                    let key = (p, owner, a);
                    if c.bound_assoc.get(&key).is_some_and(|old| *old != t) {
                        c.err(tspan, format!("`{}` is already asked for with another type", key.2));
                        continue;
                    }
                    c.bound_assoc.insert(key, t);
                }
            }
        };
        for w in ordered {
            let (pname, pspan) = &w.param;
            if pname.contains("::") {
                flush(self, &mut late);
            }
            let gp = params.iter().find(|(n, _)| n == pname).map(|p| p.1);
            let gp = match (gp, pname.split_once("::")) {
                (None, Some((base, assoc))) => match params.iter().find(|(n, _)| n == base).map(|p| p.1) {
                    Some(GP::Type(bp)) => match self.assoc_of_param(bp, base, assoc, pspan) {
                        Some(Type::Param(q)) => Some(GP::Type(q)),
                        _ => continue,
                    },
                    _ => None,
                },
                (gp, _) => gp,
            };
            let p = match gp {
                Some(GP::Type(p)) => p,
                Some(GP::Const(_)) => {
                    self.err(pspan, format!("`{pname}` is a number parameter; only type parameters can have traits"));
                    continue;
                }
                // `where K : Borrow<Q>` on a method, about a parameter of its `impl` (like Rust).
                None if what == "method" && matches!(self.find_gscope(pname), Some(GScope::Type(Type::Param(_)))) => {
                    let Some(GScope::Type(Type::Param(op))) = self.find_gscope(pname) else { continue };
                    for (k, (tr, tspan)) in w.traits.iter().enumerate() {
                        if let Some((a, _)) = w.assoc.get(k).and_then(|a| a.first()) {
                            self.err(&a.1, format!("`{pname}` is a parameter of the `impl`, so its `{}` cannot be asked for here (yet)", a.0))
                                .help("write the bound at the `impl`");
                        }
                        let targs = w.trait_args.get(k).cloned().unwrap_or_default();
                        let Some(want) = self.traits.get(tr).map(|t| t.params.len()) else {
                            self.err(tspan, format!("cannot find trait `{tr}`"));
                            continue;
                        };
                        if targs.len() != want {
                            self.err(tspan, format!("trait `{tr}` needs {want} type argument(s)"));
                            continue;
                        }
                        self.generic_scope.push(scope.clone());
                        let resolved: Vec<Type> = targs.iter().map(|a| self.resolve_type(a, false, false).map(|t| t.base).unwrap_or(Type::Unknown)).collect();
                        self.generic_scope.pop();
                        for (_, gp) in &params {
                            if let GP::Type(q) = gp {
                                if resolved.iter().any(|a| crate::types::mentions_param(*a, *q)) {
                                    self.hint_params.insert(*q);
                                }
                            }
                        }
                        self.outer_pending.push((op, tr.clone(), resolved));
                    }
                    continue;
                }
                None => {
                    let e = self.err(pspan, format!("`{pname}` is not a type parameter of this {what}"));
                    if params.is_empty() {
                        e.help(format!("declare it first: `<{pname}>` after the name"));
                    } else {
                        e.help(format!("the parameters are `{}`", params_text(&params)));
                    }
                    continue;
                }
            };
            let mut bounds = param_bounds(p);
            for (k, (tr, tspan)) in w.traits.iter().enumerate() {
                let targs = w.trait_args.get(k).cloned().unwrap_or_default();
                if tr == STATIC {
                    if matches!(what, "function" | "method") {
                        bounds.push(tr.clone());
                    } else {
                        self.err(tspan, format!("`'static` can only be asked for by a function or a method, not by this {what}"))
                            .help("write it on the functions that take the value: `void fn start<F>(own F f) where F : void FnOnce(), 'static`");
                    }
                    continue;
                }
                if !self.traits.contains_key(tr) {
                    let is_type = self.struct_ids.contains_key(tr) || Type::from_name(tr).is_some();
                    let e = self.err(tspan, format!("cannot find trait `{tr}`"));
                    if is_type {
                        e.label("this is a type, not a trait");
                    }
                    e.help("built-in traits are `Comparable`, `Equatable`, `Printable` and `Copy`; declare others with `trait Name { ... }`");
                    continue;
                }
                let want = self.traits.get(tr).map(|t| t.params.len()).unwrap_or(0);
                let short = tr.rsplit("::").next().unwrap_or(tr).to_string();
                if crate::types::fn_trait(tr).is_some() && !matches!(targs.as_slice(), [(TypeExpr::Func { .. }, _)]) {
                    self.err(tspan, format!("`{short}` needs the parameters and the result of what is called"))
                        .help(format!("write them like in a function type: `where {pname} : bool {short}(i32)`; without a result `void {short}()`"));
                    continue;
                }
                if targs.len() != want {
                    let at = targs.first().map(|a| a.1.clone()).unwrap_or(tspan.clone());
                    if want == 0 {
                        self.err(&at, format!("trait `{tr}` takes no type arguments")).help(format!("write `where {pname} : {tr}`"));
                    } else {
                        let names: Vec<String> = self.traits[tr].params.iter().map(|(n, _)| n.clone()).collect();
                        self.err(&at, format!("trait `{tr}` needs {want} type argument(s): `{tr}<{}>`", names.join(", ")));
                    }
                    continue;
                }
                if !targs.is_empty() {
                    self.generic_scope.push(scope.clone());
                    let resolved: Vec<Type> = targs.iter().map(|a| self.resolve_type(a, false, false).map(|t| t.base).unwrap_or(Type::Unknown)).collect();
                    self.generic_scope.pop();
                    if let Some(old) = self.bound_args.get(&(p, tr.clone())) {
                        if *old != resolved {
                            self.err(tspan, format!("`{pname}` already needs `{tr}` with other type arguments"))
                                .help("a type parameter can need a generic trait only once (yet)");
                            continue;
                        }
                    }
                    for (_, gp) in &params {
                        if let GP::Type(q) = gp {
                            if crate::types::fn_trait(tr).is_none() && resolved.iter().any(|a| crate::types::mentions_param(*a, *q)) {
                                self.hint_params.insert(*q);
                            }
                        }
                    }
                    self.bound_args.insert((p, tr.clone()), resolved);
                    if crate::types::plain_trait(tr).is_some() {
                        self.hint_params.insert(p);
                    }
                }
                if let Some(given) = w.assoc.get(k).filter(|a| !a.is_empty()) {
                    late.push((p, &w.traits[k], given));
                }
                for s in self.with_supers(tr) {
                    if !bounds.contains(&s) {
                        bounds.push(s);
                    }
                }
            }
            set_param_bounds(p, bounds);
        }
        flush(self, &mut late);
        (params, scope)
    }

    /// What a name means in the generic code being checked.
    pub(super) fn find_gscope(&self, name: &str) -> Option<GScope> {
        self.generic_scope.iter().rev().find_map(|s| s.get(name).copied())
    }

    /// A generic struct: its parameters and its template (`Pair<A, B>`).
    pub(super) fn declare_generic_struct(&mut self, s: &StructDecl) {
        let name = &s.name.0;
        let (params, scope) = self.make_generic_params(&s.generics, &s.wheres, &[], "struct");
        let args: Vec<GArg> = params.iter().map(|p| garg_of(p.1)).collect();
        // `Pair<A, B>` (constant parameters by name only).
        let names: Vec<&str> = params.iter().map(|p| p.0.as_str()).collect();
        let shown = format!("{name}<{}>", names.join(", "));
        let id = register_struct(&shown, s.copy);
        if s.packed {
            crate::types::set_packed(id);
        }
        if s.union {
            crate::types::set_union(id);
        }
        if let Some((n, _)) = s.align {
            crate::types::set_align(Type::Struct(id), n);
        }
        set_instance(id, id, args.clone());
        self.instances.insert((id, args), id);
        self.struct_ids.insert(name.clone(), id);
        self.struct_names.insert(id, name.clone());
        self.structs.insert(id, StructInfo { name: shown, fields: Vec::new() });
        self.generic_structs.insert(name.clone(), GenericStruct { template: id, statics: (0..params.len()).filter(|k| self.static_params.contains(&(name.clone(), *k))).collect(), params, scope, const_fields: Vec::new() });
    }

    // ----- instances and substitution -----------------------------------------

    /// The struct `template` with these arguments (`Pair<i32, string>`), made
    /// once and then reused. `None` when the type nests too deeply.
    pub(super) fn instantiate(&mut self, template: usize, args: Vec<GArg>) -> Option<usize> {
        if let Some(&id) = self.instances.get(&(template, args.clone())) {
            return Some(id);
        }
        let base = self.struct_names.get(&template).cloned().unwrap_or_default();
        let shown: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let name = format!("{base}<{}>", shown.join(", "));
        if name.len() > 1000 || self.instances.len() > 20_000 {
            if !self.too_deep {
                self.too_deep = true;
                let span = self.generic_structs.get(&base).map(|_| 0..0).unwrap_or(0..0);
                self.err(&span, format!("the generic struct `{base}` makes types that nest without end"))
                    .help("a field must not use the struct with its own parameter wrapped in it again");
            }
            return None;
        }
        let id = register_struct(&name, crate::types::struct_is_copy(template));
        if crate::types::is_packed(template) {
            crate::types::set_packed(id);
        }
        if crate::types::is_union(template) {
            crate::types::set_union(id);
        }
        if let Some(n) = crate::types::align_attr(Type::Struct(template)) {
            crate::types::set_align(Type::Struct(id), n);
        }
        set_instance(id, template, args.clone());
        self.instances.insert((template, args), id);
        self.structs.insert(id, StructInfo { name, fields: Vec::new() });
        if self.fields_ready {
            self.fill_instance(id);
        } else {
            self.pending_instances.push(id);
        }
        Some(id)
    }

    /// The fields of an instance: those of the template with the arguments put in.
    pub(super) fn fill_instance(&mut self, id: usize) {
        let Some((template, args)) = instance_of(id) else { return };
        let Some(g) = self.generic_structs.get(self.struct_names.get(&template).map(|s| s.as_str()).unwrap_or("")) else {
            return;
        };
        let env = Self::env_of(&g.params.clone(), &args);
        let fields = self.structs[&template].fields.clone();
        let fields: Vec<(String, Ty)> = fields.into_iter().map(|(n, t)| (n, Ty { base: self.subst_type(t.base, &env), ..t })).collect();
        crate::types::set_struct_fields(id, fields.iter().map(|f| f.1.base).collect());
        self.structs.get_mut(&id).unwrap().fields = fields;
    }

    pub(super) fn fill_pending_instances(&mut self) {
        self.fields_ready = true;
        while let Some(id) = self.pending_instances.pop() {
            self.fill_instance(id);
        }
    }

    pub(super) fn env_of(params: &[(String, GP)], args: &[GArg]) -> Env {
        let mut env = Env::default();
        for ((_, gp), arg) in params.iter().zip(args) {
            match (gp, arg) {
                (GP::Type(p), GArg::Type(t)) => {
                    env.types.insert(*p, *t);
                }
                (GP::Const(c), GArg::Len(n)) => {
                    env.lens.insert(*c, *n);
                }
                _ => {}
            }
        }
        env
    }

    fn subst_len(n: usize, env: &Env) -> usize {
        match len_param(n) {
            Some(c) => env.lens.get(&c).copied().unwrap_or(n),
            None => n,
        }
    }

    /// The type with the parameters in `env` replaced by their values.
    pub(super) fn subst_type(&mut self, t: Type, env: &Env) -> Type {
        match t {
            Type::Param(p) => match env.types.get(&p) {
                Some(v) => *v,
                None => match self.projections.get(&p).cloned() {
                    // `T::Output` with `T` known: the type the impl names.
                    Some((base, tr, name)) if env.types.contains_key(&base) => {
                        let b = env.types[&base];
                        // `where T : Mul<f64>`: the impl of `Mul<f64>`, not of another `Mul<...>`.
                        let want: Option<Vec<Type>> = self.bound_args.get(&(base, tr.clone())).cloned().map(|w| w.iter().map(|x| self.subst_type(*x, env)).collect());
                        self.assoc_type_for(b, &tr, &name, want.as_deref()).unwrap_or(Type::Unknown)
                    }
                    _ => t,
                },
            },
            Type::Struct(sid) => {
                let Some((template, args)) = instance_of(sid) else { return t };
                let new: Vec<GArg> = args
                    .iter()
                    .map(|a| match a {
                        GArg::Type(x) => GArg::Type(self.subst_type(*x, env)),
                        GArg::Len(n) => GArg::Len(Self::subst_len(*n, env)),
                    })
                    .collect();
                if new == args {
                    return t;
                }
                match self.instantiate(template, new) {
                    Some(id) => Type::Struct(id),
                    None => Type::Unknown,
                }
            }
            Type::Enum(eid) => {
                let Some((template, args)) = enum_instance_of(eid) else { return t };
                let new: Vec<GArg> = args
                    .iter()
                    .map(|a| match a {
                        GArg::Type(x) => GArg::Type(self.subst_type(*x, env)),
                        GArg::Len(n) => GArg::Len(Self::subst_len(*n, env)),
                    })
                    .collect();
                if new == args {
                    return t;
                }
                match self.instantiate_enum(template, new) {
                    Some(id) => Type::Enum(id),
                    None => Type::Unknown,
                }
            }
            Type::Tuple(id) => {
                let elems = tuple_elems(id).into_iter().map(|e| self.subst_type(e, env)).collect();
                intern_tuple(elems)
            }
            Type::Result(id) => {
                let (ok, err) = result_types(id);
                let (ok, err) = (self.subst_type(ok, env), self.subst_type(err, env));
                intern_result(ok, err)
            }
            Type::Array(id) => {
                let (e, n) = array_info(id);
                let e = self.subst_type(e, env);
                intern_array(e, Self::subst_len(n, env))
            }
            Type::Slice(id) => {
                let e = self.subst_type(crate::types::slice_elem(id), env);
                intern_slice(e)
            }
            Type::Ptr(id) => {
                let (e, w) = crate::types::ptr_info(id);
                let e = self.subst_type(e, env);
                intern_ptr(e, w)
            }
            Type::Borrow(id) => {
                let (e, m) = crate::types::borrow_info(id);
                let e = self.subst_type(e, env);
                crate::types::intern_borrow(e, m)
            }
            Type::Ref(id) => {
                let (e, m) = crate::types::ref_info(id);
                let e = self.subst_type(e, env);
                crate::types::intern_ref(e, m)
            }
            Type::Func(id) => {
                let (params, ret) = fn_sig(id);
                let params = params.into_iter().map(|p| self.subst_ty(p, env)).collect();
                let ret = self.subst_ty(ret, env);
                crate::types::intern_fn_abi(params, ret, crate::types::fn_is_c(id))
            }
            _ => t,
        }
    }

    /// Like `subst_type`; a read borrow of what turns out to be a copy type
    /// becomes a plain copy (as if the code had been written for that type).
    pub(super) fn subst_ty(&mut self, t: Ty, env: &Env) -> Ty {
        let base = self.subst_type(t.base, env);
        let reference = if t.reference == RefKind::Shared && base.is_copy() { RefKind::None } else { t.reference };
        Ty { base, reference }
    }

    /// Finds values for the parameters in `vars` so that `pat` becomes `act`.
    /// Parameters already found keep their value (a mismatch is reported later
    /// when the arguments are checked).
    pub(super) fn unify(&mut self, pat: Type, act: Type, env: &mut Env, vars: &[GP]) {
        if act == Type::Unknown {
            return;
        }
        match (pat, act) {
            (Type::Param(p), _) if vars.contains(&GP::Type(p)) => {
                env.types.entry(p).or_insert(act);
            }
            (Type::Struct(a), Type::Struct(b)) => {
                if let (Some((ta, aa)), Some((tb, ab))) = (instance_of(a), instance_of(b)) {
                    if ta == tb {
                        for (x, y) in aa.iter().zip(ab.iter()) {
                            match (x, y) {
                                (GArg::Type(x), GArg::Type(y)) => self.unify(*x, *y, env, vars),
                                (GArg::Len(x), GArg::Len(y)) => Self::unify_len(*x, *y, env, vars),
                                _ => {}
                            }
                        }
                    }
                }
            }
            (Type::Enum(a), Type::Enum(b)) => {
                if let (Some((ta, aa)), Some((tb, ab))) = (enum_instance_of(a), enum_instance_of(b)) {
                    if ta == tb {
                        for (x, y) in aa.iter().zip(ab.iter()) {
                            if let (GArg::Type(x), GArg::Type(y)) = (x, y) {
                                self.unify(*x, *y, env, vars);
                            }
                        }
                    }
                }
            }
            (Type::Tuple(a), Type::Tuple(b)) => {
                for (x, y) in tuple_elems(a).into_iter().zip(tuple_elems(b)) {
                    self.unify(x, y, env, vars);
                }
            }
            (Type::Result(a), Type::Result(b)) => {
                let ((x1, y1), (x2, y2)) = (result_types(a), result_types(b));
                self.unify(x1, x2, env, vars);
                self.unify(y1, y2, env, vars);
            }
            (Type::Array(a), Type::Array(b)) => {
                let ((e1, n1), (e2, n2)) = (array_info(a), array_info(b));
                self.unify(e1, e2, env, vars);
                Self::unify_len(n1, n2, env, vars);
            }
            (Type::Slice(a), Type::Slice(_) | Type::Array(_) | Type::Struct(_)) => {
                if let Some(e) = self.view_elem(act) {
                    self.unify(crate::types::slice_elem(a), e, env, vars);
                }
            }
            // `f(r)` with a borrow `r` of an array, where `T[]` is read.
            (Type::Slice(_), Type::Ref(b)) => self.unify(pat, crate::types::ref_info(b).0, env, vars),
            (Type::Ptr(a), Type::Ptr(b)) => {
                self.unify(crate::types::ptr_info(a).0, crate::types::ptr_info(b).0, env, vars);
            }
            (Type::Ref(a), _) => {
                // A pointer, or a value that is lent without a type (`f(mut player)`).
                let e = match act {
                    Type::Ref(b) => crate::types::ref_info(b).0,
                    Type::Borrow(b) => crate::types::borrow_info(b).0,
                    other => other,
                };
                self.unify(crate::types::ref_info(a).0, e, env, vars);
            }
            (Type::Ptr(a), Type::Ref(b)) => {
                self.unify(crate::types::ptr_info(a).0, crate::types::ref_info(b).0, env, vars);
            }
            (Type::Borrow(a), Type::Borrow(b)) => {
                self.unify(crate::types::borrow_info(a).0, crate::types::borrow_info(b).0, env, vars);
            }
            (Type::Func(a), Type::Func(b)) => {
                let ((p1, r1), (p2, r2)) = (fn_sig(a), fn_sig(b));
                if p1.len() == p2.len() {
                    for (x, y) in p1.iter().zip(p2.iter()) {
                        self.unify(x.base, y.base, env, vars);
                    }
                }
                self.unify(r1.base, r2.base, env, vars);
            }
            _ => {}
        }
    }

    fn unify_len(pat: usize, act: usize, env: &mut Env, vars: &[GP]) {
        if let Some(c) = len_param(pat) {
            if vars.contains(&GP::Const(c)) {
                env.lens.entry(c).or_insert(act);
            }
        }
    }

    /// `struct Button<F> where F : void Fn()`: `F` can be called in its `impl<F>` too.
    fn inherit_fn_bounds(&mut self, from: &[(String, GP)], to: &[(String, GP)]) {
        let args: Vec<GArg> = to.iter().map(|p| garg_of(p.1)).collect();
        let env = Self::env_of(from, &args);
        for ((_, a), (_, b)) in from.iter().zip(to) {
            let (GP::Type(a), GP::Type(b)) = (a, b) else { continue };
            for tr in crate::types::FN_TRAITS {
                if let Some(sig) = self.bound_args.get(&(*a, tr.to_string())).and_then(|x| x.first().copied()) {
                    let sig = self.subst_type(sig, &env);
                    self.bound_args.entry((*b, tr.to_string())).or_insert(vec![sig]);
                }
            }
        }
    }

    /// What can be called with `(...)`: a function, a closure, or a value of a type
    /// parameter with `Fn`, `FnMut` or `FnOnce`. Gives the place of the trait in
    /// `FN_TRAITS` and the function type.
    pub(super) fn callable(&self, t: Type) -> Option<(usize, Type)> {
        let Type::Param(p) = t else { return crate::types::callable(t) };
        crate::types::FN_TRAITS.iter().enumerate().find_map(|(i, tr)| Some((i, *self.bound_args.get(&(p, tr.to_string()))?.first()?)))
    }

    /// `own List<U> fn map<T, U, F>(T[] items, F f) where F : own U Fn(T)`: the
    /// function given as `f` says what `U` is.
    pub(super) fn bind_fn_bounds(&mut self, params: &[(String, GP)], env: &mut Env, vars: &[GP], outer: &Env) {
        for _ in 0..2 {
            for (_, gp) in params {
                let GP::Type(p) = gp else { continue };
                let (Some((_, want)), Some(t)) = (self.callable(Type::Param(*p)), env.types.get(p).copied()) else { continue };
                if let Some((_, have)) = self.callable(t) {
                    let want = self.subst_type(want, outer);
                    self.unify(want, have, env, vars);
                }
            }
            // `where I : Iterator<Item = T>`: `T` from the values `I` gives.
            for (_, gp) in params {
                let GP::Type(p) = gp else { continue };
                let Some(t) = env.types.get(p).copied() else { continue };
                let wants: Vec<_> = self.bound_assoc.iter().filter(|(k, _)| k.0 == *p).map(|(k, w)| (k.1.clone(), k.2.clone(), *w)).collect();
                for (tr, name, want) in wants {
                    if implements(t, &tr) {
                        if let Some(have) = self.assoc_type_for(t, &tr, &name, None) {
                            let want = self.subst_type(want, outer);
                            self.unify(want, have, env, vars);
                        }
                    }
                }
            }
        }
    }

    /// `where F : bool Fn(i32)`: whether `t` can be called so.
    #[allow(clippy::too_many_arguments)]
    fn check_fn_bound(&mut self, pname: &str, p: usize, t: Type, tr: &str, env: &Env, outer: &Env, span: &Span, owner: &str) -> bool {
        // (`Fn` also puts `FnMut` and `FnOnce` among the bounds: one error is enough.)
        let Some(want) = self.bound_args.get(&(p, tr.to_string())).and_then(|a| a.first().copied()) else { return true };
        let level = crate::types::fn_trait(tr).unwrap_or(0);
        let short = tr.rsplit("::").next().unwrap_or(tr);
        let written = want;
        let want = self.subst_type(want, outer);
        let want = self.subst_type(want, env);
        // `bool fn(i32)` is written `bool Fn(i32)` in a bound.
        let shown = want.to_string().replacen(" fn(", &format!(" {short}("), 1);
        let Some((kind, have)) = self.callable(t) else {
            let help = match t {
                Type::Func(_) => "a C function (`extern \"C\"`) has no function trait: calling it needs `unsafe`; wrap the call in a lambda".to_string(),
                Type::Param(_) => format!("add `where {t} : {shown}` to the code that uses it"),
                _ => "give a function (its name) or a lambda: `i32 fn(i32 x) => x + 1`".to_string(),
            };
            self.err(span, format!("`{t}` cannot be called, but `{pname}` of {owner} needs `{shown}`")).help(help);
            return false;
        };
        if have != want && !have.fits_into(want) && !want.to_string().contains("{unknown}") {
            self.err(span, format!("`{pname}` of {owner} needs `{shown}`, but this function has another type"))
                .label(format!("expected `{want}`, found `{have}`"))
                .help("the parameters and the result must be the same, also what is `own` or `mut`");
            return false;
        }
        if kind > level {
            let has = crate::types::FN_TRAITS[kind].rsplit("::").next().unwrap_or("");
            let e = self.err(span, format!("`{pname}` of {owner} needs `{short}`, but this closure has only `{has}`"));
            if kind == 2 {
                e.label("it gives away a variable it uses, so it can be called only once")
                    .help("give away a copy inside the lambda (`own x.copy()`), so that it can be called again");
            } else {
                e.label("it changes a variable it uses")
                    .help(format!("where the closure may change what it uses, the function must be declared with `where {pname} : ... FnMut(...)` and a `mut {pname}` parameter"));
            }
            return false;
        }
        // The caller of a `string Fn(i32)` counts on a result that borrows only from
        // the arguments. (`T Fn(i32)` with `T` = `string` is followed as any `T`.)
        if let (Type::Closure(id), Type::Func(w)) = (t, written) {
            let ret = fn_sig(w).1;
            let known = ret.is_ref() && !fn_sig(match want { Type::Func(x) => x, _ => w }).1.is_copy() || carries_borrow(ret.base);
            if known && crate::types::closure(id).lends {
                self.err(span, format!("the result of this closure borrows a variable it uses, but `{pname}` of {owner} is `{shown}`"))
                    .label("such a result may borrow only from the arguments")
                    .help("return a new value from the lambda instead (`own ... fn(...)`)");
                return false;
            }
        }
        true
    }

    /// Reports arguments that lack a trait their parameter needs.
    pub(super) fn check_bounds(&mut self, params: &[(String, GP)], env: &Env, span: &Span, owner: &str) -> bool {
        let mut ok = true;
        let outer = self.outer_env.take().unwrap_or_default();
        for (pname, gp) in params {
            let GP::Type(p) = gp else { continue };
            let Some(&t) = env.types.get(p) else { continue };
            let bounds = param_bounds(*p);
            let needs_enum = bounds.iter().any(|b| b == "std::core::Enum") && !implements(t, "std::core::Enum");
            let mut bad_assoc = true;
            if bounds.iter().any(|b| b == STATIC) && bounds.iter().any(|b| crate::types::is_lending(b)) && carries_borrow(t) {
                // Rust's `T : for<'de> Deserialize<'de>`: the value is made from something that ends.
                self.err(span, format!("`{pname}` of {owner} must not borrow anything that may end (`'static`), but `{t}` may"))
                    .help("use a type that owns all it holds (a `String` instead of a `string`)");
                ok = false;
                continue;
            }
            for b in bounds {
                if crate::types::fn_trait(&b).is_some() {
                    ok &= self.check_fn_bound(pname, *p, t, &b, env, &outer, span, owner);
                    continue;
                }
                if implements(t, &b) {
                    // `where T : Convert<f64>`: the impl must be for the same arguments.
                    if let Some(want) = self.bound_args.get(&(*p, b.clone())).cloned() {
                        let want: Vec<Type> = want.iter().map(|w| self.subst_type(*w, env)).collect();
                        let have = self.trait_args_of(t, &b);
                        let fits = |h: &Vec<Type>| self.fit_args(h, &want).is_some() || h.iter().chain(&want).any(|x| *x == Type::Unknown);
                        if !have.is_empty() && !have.iter().any(fits) {
                            ok = false;
                            let shown = |v: &[Type]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(", ");
                            let list: Vec<String> = have.iter().map(|h| format!("`{b}<{}>`", shown(h))).collect();
                            self.err(span, format!("`{t}` has {}, but `{pname}` of {owner} needs `{b}<{}>`", list.join(" and "), shown(&want)));
                        }
                    }
                    continue;
                }
                bad_assoc = false;
                // `Enum` brings `Copy`, `Equatable`, `Printable`: one error is enough.
                if needs_enum && b != "std::core::Enum" {
                    continue;
                }
                ok = false;
                if b == STATIC {
                    self.err(span, format!("`{pname}` of {owner} must not borrow anything that may end (`'static`), but `{t}` may"))
                        .help(format!("add `'static` to what it needs in the code that uses it: `where {t} : 'static`"));
                    continue;
                }
                if b == SEND || b == SYNC {
                    self.lacks_auto_err(t, &b, span, format!("`{pname}` of {owner} needs"));
                    continue;
                }
                let help = match t {
                    Type::Param(_) => format!("add `where {t} : {b}` to the code that uses it"),
                    _ if b == "std::core::Enum" => "only enums whose variants carry no data have `Enum` (e.g. `enum Color { Red, Green, Blue }`)".to_string(),
                    _ if b == "std::core::Clone" => self.clone_help(t),
                    _ if b == "std::core::Copy" => format!("`{t}` is not copied automatically; numbers, `bool`, pointers, copy structs and data-less enums are `Copy`"),
                    Type::Struct(_) | Type::Enum(_) => {
                        format!("add `{} {{ ... }}`{}", self.impl_header_example_t(t, &b), self.trait_methods_hint(&b))
                    }
                    _ if !self.from_std(&b) && (matches!(t, Type::Tuple(_) | Type::Result(_)) || crate::types::IMPL_BUILTINS.contains(&t)) => format!("add `impl {b} for {t} {{ ... }}`{}", self.trait_methods_hint(&b)),
                    _ if t.is_numeric() || t == Type::Bool => match b.trim_start_matches("std::core::").trim_end_matches("Assign") {
                        "Add" | "Sub" | "Mul" | "Div" | "Rem" => "only numbers have `+ - * / %`".to_string(),
                        "BitAnd" | "BitOr" | "BitXor" | "Not" => "only integers and `bool` have `& | ^ !`".to_string(),
                        "Shl" | "Shr" => "only integers have `<<` and `>>`".to_string(),
                        "Neg" => "only signed integers and floats have `-x`".to_string(),
                        _ => format!("`{t}` does not have the trait `{b}`; only structs and enums can get traits with `impl {b} for ...`"),
                    },
                    _ if b == "std::core::Printable" && t.amp().is_some() => {
                        let (v, _) = t.amp().unwrap_or((t, false));
                        match v {
                            Type::Struct(_) | Type::Enum(_) => format!("a borrow prints the value behind it: add `{} {{ ... }}`{}", self.impl_header_example_t(v, &b), self.trait_methods_hint(&b)),
                            _ => format!("a borrow prints the value behind it, and `{v}` cannot be printed"),
                        }
                    }
                    _ if t.amp().is_some() => format!("`{t}` is a borrow; use the value behind it, with `*` (`*x`)"),
                    _ => format!("`{t}` does not have the trait `{b}`; only structs and enums can get traits with `impl {b} for ...`"),
                };
                self.err(span, format!("`{t}` does not have the trait `{b}`, which `{pname}` of {owner} needs"))
                    .help(help);
            }
            if bad_assoc {
                let mut all = outer.clone();
                all.types.extend(env.types.iter().map(|(k, v)| (*k, *v)));
                all.lens.extend(env.lens.iter().map(|(k, v)| (*k, *v)));
                if let Some((tr, name, have, want)) = self.wrong_assoc(*p, t, &all) {
                    ok = false;
                    let short = tr.rsplit("::").next().unwrap_or(&tr);
                    self.err(span, format!("`{name}` of `{t}` is `{have}`, but `{pname}` of {owner} needs `{short}<{name} = {want}>`"));
                }
            }
        }
        ok
    }

    /// `t` does not have `Send` or `Sync` (`tr`), which `who` ("... needs") asks for.
    pub(super) fn lacks_auto_err(&mut self, t: Type, tr: &str, span: &Span, who: String) {
        let short = tr.rsplit("::").next().unwrap_or(tr).to_string();
        let does = if tr == SEND { "given to another thread" } else { "used by several threads at once" };
        let Some(mut chain) = crate::types::lacks_auto(t, tr, &mut Vec::new()) else { return };
        // What the library's own types are made of says nothing to the user.
        let library = |x: Type| self.from_std(&self.base_type_name(x));
        if let Some(at) = chain.iter().position(|x| library(x.0)) {
            let asks = |x: &(Type, bool)| crate::types::has_rule_for(x.0, if x.1 { SEND } else { SYNC });
            if chain[at..].iter().all(|x| library(x.0) || matches!(x.0, Type::Ptr(_) | Type::Array(_) | Type::Tuple(_))) {
                let last = chain[at..].iter().position(|x| !asks(x)).unwrap_or(0);
                chain.truncate(at + last + 1);
            }
        }
        let (part, send) = *chain.last().expect("at least the type itself");
        let holder = chain.iter().rev().nth(1).map(|x| x.0);
        let shown = if matches!(t, Type::Closure(_)) { "this closure".to_string() } else { format!("`{t}`") };
        let msg = format!("{shown} cannot be {does}: it does not have `{short}`, which {who}");
        let changes = crate::types::has_impl(part, "std::core::InnerMut");
        let label = match holder {
            Some(Type::Closure(id)) => {
                let name = crate::types::closure(id).captures.into_iter().find(|c| c.ty.base == part).map(|c| c.name).unwrap_or_default();
                format!("it uses `{name}`, a `{part}`")
            }
            Some(h) if h != t => format!("`{h}` in it has `{part}`"),
            _ if part != t => format!("it has `{part}` inside"),
            _ if changes && !send => "it changes through a read-only borrow".to_string(),
            _ => String::new(),
        };
        let help = match part {
            Type::Param(_) => format!("add `where {part} : {}` to the code that uses it", if send { "Send" } else { "Sync" }),
            Type::Ptr(_) => format!("a raw pointer has neither `Send` nor `Sync`; if your type makes sure that threads do not get into each other's way, say it with `unsafe impl {short} for ... {{ }}`"),
            _ if changes && !send => format!("`{part}` changes through a read-only borrow; share an `Atomic` or a `Mutex`, or if it is safe say it with `unsafe impl Sync for ... {{ }}`"),
            _ if send => format!("a `{part}` must stay in the thread that made it"),
            _ => format!("only one thread at a time may use a `{part}`"),
        };
        let e = self.err(span, msg);
        if !label.is_empty() {
            e.label(label);
        }
        e.help(help);
    }

    /// Notes which arguments of the call must not borrow anything that may end: those
    /// that give a parameter with `'static`, also through the result of a closure.
    pub(super) fn note_static_args(&mut self, gparams: &[(String, GP)], sig: &[Ty], span: &Span, what: &str) {
        let wants = |p: usize| param_bounds(p).iter().any(|b| b == STATIC);
        let ids: Vec<usize> = gparams.iter().filter_map(|(_, gp)| if let GP::Type(p) = gp { Some(*p) } else { None }).collect();
        if !ids.iter().any(|p| wants(*p)) {
            return;
        }
        let gives = |p: usize| crate::types::FN_TRAITS.iter().any(|tr| self.bound_args.get(&(p, tr.to_string())).into_iter().flatten().any(|f| ids.iter().any(|q| wants(*q) && crate::types::mentions_param(*f, *q))));
        let mask: Vec<bool> = sig.iter().map(|t| ids.iter().any(|p| crate::types::mentions_param(t.base, *p) && (wants(*p) || gives(*p)))).collect();
        self.static_args.insert((span.start, span.end), (mask, what.to_string()));
    }

    /// Like `impl_header_example`, for a struct or an enum.
    pub(super) fn impl_header_example_t(&self, t: Type, tr: &str) -> String {
        match t {
            Type::Struct(sid) => self.impl_header_example(sid, tr),
            Type::Enum(eid) => {
                let template = enum_instance_of(eid).map(|i| i.0).unwrap_or(eid);
                let base = self.enums.get(&template).map(|e| e.name.clone()).unwrap_or_default();
                match self.generic_enums.get(&base) {
                    Some(g) => {
                        let names: Vec<&str> = g.params.iter().map(|p| p.0.as_str()).collect();
                        format!("impl<{0}> {tr} for {base}<{0}>", names.join(", "))
                    }
                    None => format!("impl {tr} for {base}"),
                }
            }
            _ => format!("impl {tr} for {t}"),
        }
    }

    /// `impl Comparable for Point`, `impl<T> Printable for Box<T>` – the header
    /// of an impl of a trait for a struct, for hints.
    pub(super) fn impl_header_example(&self, sid: usize, tr: &str) -> String {
        let base = self.base_struct_name(sid);
        match self.generic_structs.get(&base) {
            Some(g) => {
                let decl: Vec<String> = g
                    .params
                    .iter()
                    .map(|(n, gp)| match gp {
                        GP::Type(_) => n.clone(),
                        GP::Const(c) => format!("{} {n}", const_param(*c).1),
                    })
                    .collect();
                let names: Vec<&str> = g.params.iter().map(|p| p.0.as_str()).collect();
                format!("impl<{}> {tr} for {base}<{}>", decl.join(", "), names.join(", "))
            }
            None => format!("impl {tr} for {base}"),
        }
    }

    /// `: compare(this, Point other)` – what an impl of the trait must contain.
    fn trait_methods_hint(&self, tr: &str) -> String {
        match self.traits.get(tr) {
            Some(info) if !info.methods.is_empty() => {
                let names: Vec<String> = info.methods.iter().map(|(n, _)| format!("`{n}`")).collect();
                format!(" with {}", names.join(", "))
            }
            _ => String::new(),
        }
    }

    /// The name a struct or enum was declared with (`Pair` for `Pair<i32, i32>`).
    pub(super) fn base_type_name(&self, t: Type) -> String {
        match t {
            Type::Struct(sid) => self.base_struct_name(sid),
            Type::Enum(eid) => self.enums.get(&eid).map(|e| e.name.clone()).unwrap_or_default(),
            _ => t.to_string(),
        }
    }

    /// The name of the struct declaration a struct type comes from (`Pair` for `Pair<i32, i32>`).
    pub(super) fn base_struct_name(&self, sid: usize) -> String {
        let template = instance_of(sid).map(|i| i.0).unwrap_or(sid);
        self.struct_names
            .get(&template)
            .cloned()
            .unwrap_or_else(|| self.structs.get(&sid).map(|s| s.name.clone()).unwrap_or_default())
    }

    /// `x.len<i32>()` of a function without type parameters.
    pub(super) fn no_targs(&mut self, at: &Span, what: &str, name: &str) {
        self.err(at, format!("{what} has no type parameters"))
            .help(format!("remove the `<...>`: `{}(...)`", crate::ast::base_method_name(name)));
    }

    /// `wire.next<ToHost>()`: the type arguments written for a method (or a function of a
    /// type), kept for `infer_generic_env`. The parameters that the method has from its
    /// `impl` (`Q` of `impl<K, Q> Index<Q> for ...`) are not written, like in Rust.
    /// `false` after an error.
    pub(super) fn give_targs(&mut self, params: &[(String, GP)], targs: &[Spanned<TypeExpr>], span: &Span, what: &str) -> bool {
        self.given_env = None;
        let Some(first) = targs.first() else { return true };
        let own: Vec<(String, GP)> = params.iter().filter(|p| !self.impl_extras.contains(&garg_of(p.1))).cloned().collect();
        if own.is_empty() {
            self.no_targs(&first.1, what, what.trim_start_matches("method ").trim_matches('`'));
            return false;
        }
        let Some(gargs) = self.resolve_targs(&own, targs, span, what, false) else { return false };
        self.given_env = Some(Self::env_of(&own, &gargs));
        true
    }

    /// `generic_call` of a function of a type with the type arguments `targs` (maybe none).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn own_generic_call(
        &mut self,
        g: &GenericFn,
        targs: &[Spanned<TypeExpr>],
        args: &[Spanned<Expr>],
        span: &Span,
        expected: Option<Ty>,
        what: String,
        key: String,
    ) -> (Ty, Vec<Origin>) {
        if self.fn_packs.contains_key(&key) {
            let explicit = if targs.is_empty() { None } else { Some(targs) };
            return self.generic_call(g, explicit, args, span, expected, what, key);
        }
        if !self.give_targs(&g.params, targs, span, &what) {
            self.check_args_read(args);
            return unknown();
        }
        self.generic_call(g, None, args, span, expected, what, key)
    }

    /// Resolves written arguments `<i32, 16>` for these parameters and checks
    /// their traits.
    pub(super) fn resolve_gargs(
        &mut self,
        params: &[(String, GP)],
        args: &[Spanned<TypeExpr>],
        span: &Span,
        owner: &str,
        // Whether an argument may be a slice, kept as a borrow (`Option<T[]>`,
        // Rust's `Option<&[T]>`): in enums.
        slices: bool,
    ) -> Option<Vec<GArg>> {
        let out = self.resolve_targs(params, args, span, owner, slices)?;
        let env = Self::env_of(params, &out);
        self.check_bounds(params, &env, span, owner).then_some(out)
    }

    /// Computes the number for the parameter `name`. It is computed like the length of an
    /// array, but a mistake is told about the parameter.
    fn const_arg(&mut self, name: &str, value: impl FnOnce(&mut Self) -> Length) -> Length {
        let from = self.errors.len();
        let v = value(self);
        let what = format!("the value of `{name}`");
        let plain = |t: &mut String| {
            for old in ["the length of this array", "the length of an array", "the length of the array", "a length"] {
                *t = t.replace(old, &what);
            }
            *t = t.replace("`i32[100]`, `i32[MAX * 2]`", "`16`, `{ MAX * 2 }`");
        };
        for d in &mut self.errors[from..] {
            plain(&mut d.msg);
            d.label.iter_mut().chain(&mut d.help).for_each(plain);
            d.notes.iter_mut().for_each(|n| plain(&mut n.1));
        }
        v
    }

    /// `resolve_gargs` without the traits.
    pub(super) fn resolve_targs(&mut self, params: &[(String, GP)], args: &[Spanned<TypeExpr>], span: &Span, owner: &str, slices: bool) -> Option<Vec<GArg>> {
        if args.len() != params.len() {
            self.err(span, format!("{owner} takes {} type argument(s), but {} were given", params.len(), args.len()))
                .help(format!("its parameters are `{}`", params_text(params)));
            return None;
        }
        let mut out = Vec::new();
        let mut ok = true;
        for ((pname, gp), a) in params.iter().zip(args) {
            match gp {
                GP::Type(_) => match self.resolve_type(a, false, false) {
                    Some(t) if t.is_unknown() => ok = false,
                    Some(t) => {
                        if matches!(t.base, Type::Slice(_)) && slices {
                            out.push(GArg::Type(crate::types::intern_borrow(t.base, false)));
                            continue;
                        }
                        if matches!(t.base, Type::Slice(_)) {
                            self.err(&a.1, format!("a slice `{}` cannot be a type argument", t.base))
                                .help(format!("write the borrow with `&`: `&{}`, or use an array with a length", t.base));
                            ok = false;
                        }
                        out.push(GArg::Type(t.base));
                    }
                    None => ok = false,
                },
                GP::Const(c) => {
                    let (cname, cty) = const_param(*c);
                    let calc = match &a.0 {
                        TypeExpr::Value { calc, .. } => Some((**calc).clone()),
                        _ => None,
                    };
                    let text = match &a.0 {
                        TypeExpr::Named { name, mark: Mode::Read, legacy: None } => Some(name.clone()),
                        _ => None,
                    };
                    let n = match text {
                        Some(t) if t.starts_with(|c: char| c.is_ascii_digit()) => parse_int_literal(&t).and_then(|v| i128::try_from(v).ok()),
                        Some(t) => match self.find_gscope(&t) {
                            Some(GScope::Const(c2)) => {
                                out.push(GArg::Len(PARAM_LEN + c2));
                                continue;
                            }
                            _ if self.global_decls.contains_key(&t) || self.lookup(&t).is_some() => match self.const_arg(&cname, |c| c.const_len(&t, &a.1)) {
                                Length::Number(v) => {
                                    // (the native compiler takes only a number here)
                                    self.note_length(&a.1, &t, v);
                                    Some(v)
                                }
                                _ => {
                                    ok = false;
                                    continue;
                                }
                            },
                            _ => None,
                        },
                        None => match calc.map(|e| self.const_arg(&cname, |c| c.calc_len(&e))) {
                            Some(Length::Number(v)) => Some(v),
                            Some(_) => {
                                ok = false;
                                continue;
                            }
                            None => None,
                        },
                    };
                    match n {
                        Some(v) if v >= 0 && v <= i32::MAX as i128 && fits(v, cty) => out.push(GArg::Len(v as usize)),
                        Some(v) => {
                            self.err(&a.1, format!("{v} cannot be the value of `{cty} {cname}`"))
                                .help(format!("it is used as a length: give a number from 0 to {}", i32::MAX));
                            ok = false;
                        }
                        None => {
                            self.err(&a.1, format!("`{pname}` needs a number known when compiling, e.g. `16`"))
                                .help(format!("`{cname}` is a constant parameter (`{cty} {cname}`): write a number, an integer constant or a computation in `{{ }}` (`{{ MAX * 2 }}`)"));
                            ok = false;
                        }
                    }
                }
            }
        }
        ok.then_some(out)
    }

    /// `Pair<i32, string>` written as a type.
    pub(super) fn generic_struct_type(&mut self, name: &str, args: &[Spanned<TypeExpr>], span: &Span) -> Option<Ty> {
        let g = self.generic_structs.get(name)?.clone();
        let gargs = self.resolve_gargs(&g.params, args, span, &format!("`{name}`"), false)?;
        let id = self.instantiate(g.template, gargs)?;
        Some(Ty::value(Type::Struct(id)))
    }

    /// For every constant parameter of a generic struct: the field whose
    /// length it is (the interpreter reads the value from there). The others are
    /// kept after the fields of a value, like the types of `Enum` parameters.
    pub(super) fn find_const_fields(&mut self, s: &StructDecl) {
        let Some(g) = self.generic_structs.get(&s.name.0).cloned() else { return };
        let fields = self.structs[&g.template].fields.clone();
        let mut found = Vec::new();
        for (_, gp) in &g.params {
            let GP::Const(c) = gp else { continue };
            // (a field of a union may be empty)
            let idx = fields.iter().position(|(_, t)| !s.union && matches!(t.base, Type::Array(a) if array_info(a).1 == PARAM_LEN + c));
            if let Some(f) = idx {
                found.push((*c, f));
            }
        }
        self.generic_structs.get_mut(&s.name.0).unwrap().const_fields = found;
    }

    // ----- impl blocks ----------------------------------------------------------

    /// The parameters, `Self` type and trait of every `impl` block.
    pub(super) fn collect_impl_headers(&mut self, program: &Program) {
        self.collect_default_args(program);
        for imp in &program.impls {
            let info = self.impl_header(imp);
            self.impl_infos.push(info);
        }
    }

    /// Whether a name (struct, enum or trait) comes from the standard library.
    fn from_std(&self, name: &str) -> bool {
        name.starts_with("std::") || self.vis.item_module.get(name).is_some_and(|m| m == "std" || m.starts_with("std::") || m.starts_with("std."))
    }

    /// Whether an `impl` is written in the standard library. Only there a
    /// built-in type can get methods of its own (`impl string { }`,
    /// `impl<T> T[] { }`), like in Rust; everyone else gives it a trait.
    fn impl_in_std(&self, imp: &ImplBlock) -> bool {
        let module = self.vis.files.iter().find(|(r, _, _)| r.contains(&imp.target.1.start)).map(|f| f.1.as_str()).unwrap_or_default();
        module == "std" || module.starts_with("std.") || module.starts_with("std::")
    }

    /// Rust's orphan rule with two packages, the standard library and the
    /// program: outside std an `impl Trait for T` needs the trait, the type or
    /// a type argument of the trait (`Index<MyRange>`) to be the program's own.
    fn orphan_ok(&self, imp: &ImplBlock, tr: &str, kind: &str) -> bool {
        if self.impl_in_std(imp) {
            return true;
        }
        if !self.from_std(tr) {
            return true;
        }
        if kind == "slice" {
            // `impl MyTrait for Point[]`: the elements are the program's own.
            let elem = imp.target.0.trim_end_matches("[]");
            if (self.struct_ids.contains_key(elem) || self.enum_ids.contains_key(elem)) && !self.from_std(elem) {
                return true;
            }
        } else if kind != "builtin" && kind != "tuple" && kind != "array" && kind != "slices" && kind != "blanket" && !self.from_std(&imp.target.0) {
            return true;
        }
        fn names(t: &TypeExpr, out: &mut Vec<String>) {
            match t {
                TypeExpr::Named { name, .. } => out.push(name.clone()),
                TypeExpr::Generic { name, args, .. } => {
                    out.push(name.clone());
                    args.iter().for_each(|a| names(&a.0, out));
                }
                TypeExpr::Tuple { elems, .. } => elems.iter().for_each(|a| names(&a.0, out)),
                TypeExpr::Array { elem, .. } | TypeExpr::Ptr { elem, .. } | TypeExpr::Lifetime { inner: elem, .. } => names(&elem.0, out),
                TypeExpr::Func { .. } | TypeExpr::Value { .. } => {}
            }
        }
        let mut used = Vec::new();
        imp.trait_args.iter().for_each(|a| names(&a.0, &mut used));
        used.iter().any(|n| (self.struct_ids.contains_key(n) || self.enum_ids.contains_key(n)) && !self.from_std(n))
    }

    fn impl_header(&mut self, imp: &ImplBlock) -> Option<ImplInfo> {
        let (target, tspan) = &imp.target;
        let mut tuple = match &imp.target_tuple {
            Some(t) => Some(self.tuple_header(imp, t)?),
            None => None,
        };
        // The target: a struct or an enum, maybe generic (its template and parameters).
        let (key, generic, kind): (usize, Option<(usize, Vec<(String, GP)>)>, &str) = if let Some(t) = &tuple {
            (t.key, None, "tuple")
        } else if let Some(&sid) = self.struct_ids.get(target) {
            (sid, self.generic_structs.get(target).map(|g| (g.template, g.params.clone())), "struct")
        } else if let Some(&eid) = self.enum_ids.get(target) {
            // `impl<T> MyTrait for Option<T>`: a trait like for any other type (as `Result`).
            if target == "Option" && imp.trait_name.is_none() {
                self.err(tspan, "`Option` is built in and cannot get methods of its own")
                    .help("give it a trait instead: `impl<T> MyTrait for Option<T> { ... }`");
                return None;
            }
            (crate::types::ENUM_KEY + eid, self.generic_enums.get(target).map(|g| (g.template, g.params.clone())), "enum")
        } else if imp.generics.len() == 1 && imp.generics[0].name.0 == *target && imp.generics[0].const_ty.is_none() && imp.target_args.is_empty() {
            // `impl<T> Borrow<T> for T`: for every type (that fits the `where`), like Rust's blanket impls.
            if imp.trait_name.is_none() {
                self.err(tspan, format!("`impl<{target}> {target}` would give methods to every type; only a trait can be given this way"))
                    .help(format!("write `impl<{target}> MyTrait for {target} {{ ... }}`"));
                return None;
            }
            let gp = vec![(target.clone(), GP::Type(crate::types::register_param(target)))];
            (crate::types::BLANKET_KEY, Some((crate::types::BLANKET_KEY, gp)), "blanket")
        } else if let Some(t) = Type::from_name(target).filter(|t| crate::types::IMPL_BUILTINS.contains(t)) {
            // `impl Index<Range> for string`: a trait for a built-in type, like
            // Rust's `impl Trait for str`. Methods of its own (`impl string`): only in std, like Rust.
            if imp.trait_name.is_none() && !self.impl_in_std(imp) {
                self.err(tspan, format!("a built-in type cannot get methods of its own: `impl {target}` is not allowed"))
                    .help(format!("give it a trait instead: `impl MyTrait for {target} {{ ... }}`"));
                return None;
            }
            (crate::types::type_key(t).unwrap(), None, "builtin")
        } else if let Some((elem, len)) = target.strip_suffix(']').and_then(|t| t.split_once('[')).filter(|(_, l)| !l.is_empty()) {
            // `impl<T, usize N> AsRef<T[]> for T[N]`: a trait for every array, like Rust's
            // `impl<T, const N: usize> AsRef<[T]> for [T; N]`.
            let ok = imp.generics.iter().any(|g| g.name.0 == elem && g.const_ty.is_none())
                && imp.generics.iter().any(|g| g.name.0 == len && g.const_ty.as_ref().is_some_and(|t| t.0 == "usize"));
            if !ok {
                self.err(tspan, format!("an `impl` for arrays is written for every element type and length: `impl<{elem}, usize {len}> Trait for {elem}[{len}]`"))
                    .help("bounds go into `where` (`where T : Printable`); an impl for one element type or one length is not supported yet");
                return None;
            }
            if imp.trait_name.is_none() {
                self.err(tspan, format!("an array cannot get methods of its own: `impl {target}` is not allowed"))
                    .help(format!("give it a trait instead: `impl<{elem}, usize {len}> MyTrait for {target} {{ ... }}`"));
                return None;
            }
            let gp = vec![
                ("T".to_string(), GP::Type(crate::types::register_param("T"))),
                ("N".to_string(), GP::Const(crate::types::register_const_param("N", Type::Usize))),
            ];
            (crate::types::ARRAY_KEY, Some((crate::types::ARRAY_KEY, gp)), "array")
        } else if let Some(elem) = target.strip_suffix("[]").filter(|e| imp.generics.iter().any(|g| g.name.0 == *e && g.const_ty.is_none())) {
            // `impl<T> MyTrait for T[]`: a trait for every slice, like Rust's `impl<T> Trait for [T]`.
            if imp.trait_name.is_none() && !self.impl_in_std(imp) {
                self.err(tspan, format!("a slice cannot get methods of its own: `impl<{elem}> {target}` is not allowed"))
                    .help(format!("give it a trait instead: `impl<{elem}> MyTrait for {target} {{ ... }}`"));
                return None;
            }
            let gp = vec![(elem.to_string(), GP::Type(crate::types::register_param(elem)))];
            self.slice_owners.insert(target.clone());
            (crate::types::SLICES_KEY, Some((crate::types::SLICES_KEY, gp)), "slices")
        } else if let Some(elem) = target.strip_suffix("[]") {
            // `impl AsBytes for u8[]`: a trait for a slice type, like Rust's `impl AsRef<[u8]> for [u8]`.
            let te = TypeExpr::Named { name: elem.to_string(), mark: Mode::Read, legacy: None };
            let et = self.resolve_type(&(te, tspan.clone()), false, false)?;
            if imp.trait_name.is_none() {
                self.err(tspan, format!("a slice cannot get methods of its own: `impl {target}` is not allowed"))
                    .help(format!("give it a trait instead: `impl MyTrait for {target} {{ ... }}`"));
                return None;
            }
            let st = crate::types::intern_slice(et.base);
            (crate::types::type_key(st).unwrap(), None, "slice")
        } else {
            let e = self.err(tspan, format!("cannot find struct or enum `{target}`"));
            if Type::from_name(target).is_some() {
                e.help("built-in types already have the built-in traits; `impl` is only for structs and enums declared in this program");
            } else {
                e.help("`impl` is only for structs and enums declared in this program");
            }
            return None;
        };
        let mut extra: Vec<(String, GP)> = Vec::new();
        let mut extra_scope: HashMap<String, GScope> = HashMap::default();
        let mut extra_outer: Vec<(usize, String, Vec<Type>)> = Vec::new();
        let (params, mut scope, self_ty) = match &generic {
            None if tuple.is_some() => {
                let t = tuple.take().unwrap();
                extra = t.extra;
                extra_scope = t.extra_scope;
                extra_outer = t.extra_outer;
                (t.params, t.scope, t.self_ty)
            }
            None => {
                // `impl<Q> Index<Q> for Bag`: parameters only the trait's arguments use (like Rust).
                let in_trait = |g: &&GenericParam| imp.trait_name.is_some() && imp.trait_args.iter().any(|a| mentions_name(&a.0, &g.name.0));
                if let Some(p) = imp.generics.iter().find(|g| !in_trait(g)) {
                    self.err(&p.name.1, format!("`{target}` has no type parameters, so this `impl` cannot have any"))
                        .help(format!("write `impl {target} {{ ... }}`, or use the parameter in the trait's arguments (`impl<{0}> Trait<{0}> for {target}`)", p.name.0));
                    return None;
                }
                let extra_names: Vec<&str> = imp.generics.iter().map(|g| g.name.0.as_str()).collect();
                let about_extra = |w: &WhereClause| extra_names.contains(&w.param.0.as_str()) || w.trait_args.iter().flatten().any(|a| extra_names.iter().any(|n| mentions_name(&a.0, n)));
                let base_wheres: Vec<WhereClause> = imp.wheres.iter().filter(|w| !about_extra(w)).cloned().collect();
                let extra_wheres: Vec<WhereClause> = imp.wheres.iter().filter(|w| about_extra(w)).cloned().collect();
                if let Some(a) = imp.target_args.first() {
                    self.err(&a.1, format!("`{target}` does not take type arguments"))
                        .help(format!("write `impl {target} {{ ... }}`"));
                    return None;
                }
                let (params, mut scope) = self.make_generic_params(&[], &base_wheres, &[], "impl");
                if !imp.generics.is_empty() {
                    self.generic_scope.push(scope.clone());
                    self.outer_pending.clear();
                    let (ep, es) = self.make_generic_params(&imp.generics, &extra_wheres, &[], "method");
                    self.outer_pending.clear();
                    self.generic_scope.pop();
                    if ep.len() != imp.generics.len() {
                        return None;
                    }
                    extra = ep;
                    extra_scope = es.clone();
                    scope.extend(es);
                }
                let t = match kind {
                    "struct" => Type::Struct(key),
                    "builtin" => crate::types::IMPL_BUILTINS[key - crate::types::BUILTIN_KEY],
                    "slice" => Type::Slice(key - crate::types::SLICE_KEY),
                    _ => Type::Enum(key - crate::types::ENUM_KEY),
                };
                (params, scope, t)
            }
            Some((template, gparams)) => {
                // `impl<K, V, Q> Index<Q> for HashMap<K, V>`: parameters after the type's
                // that only the trait's arguments use (like Rust).
                let of_type: Vec<String> = match kind {
                    "struct" | "enum" => imp.target_args.iter().map(|a| type_expr_text(&a.0)).collect(),
                    "array" | "slices" => target.split(|c: char| !(c.is_alphanumeric() || c == '_')).map(str::to_string).collect(),
                    _ => vec![target.clone()],
                };
                let (mut base_generics, extra_generics): (Vec<GenericParam>, Vec<GenericParam>) =
                    imp.generics.iter().cloned().partition(|g| imp.trait_name.is_none() || imp.target_args.len() != gparams.len() && matches!(kind, "struct" | "enum") || of_type.contains(&g.name.0));
                if !matches!(kind, "struct" | "enum") {
                    // (`impl<usize N, T> ... for T[N]`: in the order of the type)
                    base_generics.sort_by_key(|g| of_type.iter().position(|n| *n == g.name.0));
                }
                let (base_generics, extra_generics) = (&base_generics[..], &extra_generics[..]);
                if let Some(g) = extra_generics.iter().find(|g| !imp.trait_args.iter().any(|a| mentions_name(&a.0, &g.name.0))) {
                    self.err(&g.name.1, format!("`{}` is not used by the type or the trait's arguments", g.name.0))
                        .help(format!("a parameter of an `impl` must appear in `{target}<...>` or in the trait's arguments (`{}<{}>`)", imp.trait_name.as_ref().unwrap().0, g.name.0));
                    return None;
                }
                let extra_names: Vec<&str> = extra_generics.iter().map(|g| g.name.0.as_str()).collect();
                let about_extra = |w: &WhereClause| extra_names.contains(&w.param.0.as_str()) || w.trait_args.iter().flatten().any(|a| extra_names.iter().any(|n| mentions_name(&a.0, n)));
                let base_wheres: Vec<WhereClause> = imp.wheres.iter().filter(|w| !about_extra(w)).cloned().collect();
                let extra_wheres: Vec<WhereClause> = imp.wheres.iter().filter(|w| about_extra(w)).cloned().collect();
                // `impl<A, B> Pair<A, B>`: the arguments are exactly the impl's parameters.
                let fits = kind == "array"
                    || kind == "blanket"
                    || kind == "slices"
                    || imp.target_args.len() == gparams.len()
                    && base_generics.len() == gparams.len()
                    && imp.target_args.iter().zip(base_generics).zip(gparams).all(|((a, p), (_, sp))| {
                        matches!(&a.0, TypeExpr::Named { name, mark: Mode::Read, legacy: None } if *name == p.name.0)
                            && matches!(sp, GP::Const(_)) == p.const_ty.is_some()
                    });
                if !fits {
                    let example: Vec<String> = gparams.iter().map(|(n, gp)| match gp {
                        GP::Type(_) => n.clone(),
                        GP::Const(c) => format!("{} {n}", const_param(*c).1),
                    }).collect();
                    let names: Vec<&str> = gparams.iter().map(|p| p.0.as_str()).collect();
                    let tr = imp.trait_name.as_ref().map(|t| format!("{} for ", t.0)).unwrap_or_default();
                    self.err(tspan, format!("an `impl` of the generic {kind} `{target}` must declare its parameters"))
                        .help(format!("write `impl<{}> {tr}{target}<{}> {{ ... }}` (any names, in the same order)", example.join(", "), names.join(", ")));
                    return None;
                }
                let inherited: Vec<Vec<String>> = gparams
                    .iter()
                    .map(|(_, gp)| match gp {
                        GP::Type(p) => param_bounds(*p),
                        GP::Const(_) => Vec::new(),
                    })
                    .collect();
                let (params, mut scope) = self.make_generic_params(base_generics, &base_wheres, &inherited, "impl");
                if params.len() != gparams.len() {
                    return None;
                }
                self.inherit_fn_bounds(&gparams, &params);
                if !extra_generics.is_empty() {
                    // Made like type parameters of a method; `K : Borrow<Q>` becomes a bound of the methods.
                    self.generic_scope.push(scope.clone());
                    self.outer_pending.clear();
                    let (ep, es) = self.make_generic_params(extra_generics, &extra_wheres, &[], "method");
                    let outer = std::mem::take(&mut self.outer_pending);
                    self.generic_scope.pop();
                    if ep.len() != extra_generics.len() {
                        return None;
                    }
                    extra = ep;
                    extra_scope = es.clone();
                    extra_outer = outer;
                    scope.extend(es);
                }
                let args: Vec<GArg> = params.iter().map(|p| garg_of(p.1)).collect();
                let t = if kind == "blanket" {
                    match args[0] {
                        GArg::Type(t) => t,
                        _ => return None,
                    }
                } else if kind == "slices" {
                    match args[0] {
                        GArg::Type(e) => crate::types::intern_slice(e),
                        _ => return None,
                    }
                } else if kind == "array" {
                    match (args[0], args[1]) {
                        (GArg::Type(e), GArg::Len(n)) => crate::types::intern_array(e, n),
                        _ => return None,
                    }
                } else if kind == "struct" {
                    Type::Struct(self.instantiate(*template, args)?)
                } else {
                    Type::Enum(self.instantiate_enum(*template, args)?)
                };
                (params, scope, t)
            }
        };
        scope.insert("Self".to_string(), GScope::Type(self_ty));
        self.impl_extras.extend(extra.iter().map(|p| garg_of(p.1)));
        if let Some((tr, trspan)) = &imp.trait_name {
            if !self.orphan_ok(imp, tr, kind) {
                let t = trspan.clone();
                if kind == "tuple" {
                    let what = if matches!(self_ty, Type::Result(_)) { "`Result`" } else { "a tuple" };
                    self.err(&t, format!("`impl {} for {target}`: the trait comes from the standard library and {what} is a type of the language", tr.rsplit("::").next().unwrap_or(tr)))
                        .label("only the standard library may write this impl")
                        .help(format!("like Rust's orphan rule, {what} is not your own type, even with your types inside: declare a trait of yours (`trait MyTrait {{ ... }}` + `impl MyTrait for {target}`), or a struct of yours instead of it"));
                    return None;
                }
                self.err(&t, format!("`impl {} for {target}`: both the trait and the type come from the standard library", tr.rsplit("::").next().unwrap_or(tr)))
                    .label("only the standard library may write this impl")
                    .help(format!("like Rust's orphan rule, the trait or the type must be your own: declare a trait of yours (`trait MyTrait {{ ... }}` + `impl MyTrait for {target}`), or wrap the value in a struct of yours"));
                return None;
            }
            if let Some(t) = self.traits.get(tr) {
                let short = tr.rsplit("::").next().unwrap_or(tr);
                match (t.is_unsafe, &imp.unsafe_at) {
                    (true, None) => {
                        self.err(trspan, format!("`{short}` is an `unsafe` trait: the compiler cannot check what it promises"))
                            .help(format!("if you make sure that it holds, write `unsafe impl {short} for {target} {{ ... }}`"));
                        return None;
                    }
                    (false, Some(at)) => {
                        self.err(at, format!("`{short}` is not an `unsafe` trait")).help("remove `unsafe`");
                        return None;
                    }
                    _ => {}
                }
            }
            if tr == "std::core::Enum" {
                self.err(trspan, "`Enum` cannot be implemented with `impl`")
                    .help("every enum whose variants carry no data has it automatically");
                return None;
            }
            if crate::types::fn_trait(tr).is_some() {
                self.err(trspan, format!("`{}` cannot be implemented with `impl`", tr.rsplit("::").next().unwrap_or(tr)))
                    .help("functions and lambdas have it from the compiler; for a type of your own write a method, and give a lambda that calls it");
                return None;
            }
            if tr == "std::core::Copy" {
                let help = if matches!(self_ty, Type::Result(_)) {
                    "a `Result` is a copy type when both its parts are".to_string()
                } else if kind == "tuple" {
                    "a tuple is a copy type when all its parts are".to_string()
                } else if kind == "struct" {
                    format!("declare the struct as `copy struct {target}` (all its fields must be copy types)")
                } else {
                    format!("declare the enum as `copy enum {target}` (all its data must be copy types)")
                };
                self.err(trspan, "`Copy` cannot be implemented with `impl`").help(help);
                return None;
            }
            if tr == "std::core::InnerMut" && self_ty.is_copy() {
                self.err(trspan, format!("`{target}` is a copy type, so it cannot have `InnerMut`"))
                    .label("a change through a read-only borrow would land in a copy")
                    .help(format!("declare `{target}` without `copy`"));
                return None;
            }
            if tr == "std::core::NoDrop" {
                if kind != "struct" || self_ty.is_copy() {
                    let why = if kind == "struct" { "a copy type has nothing to clean up" } else { "it says that the fields of a struct are not cleaned up" };
                    self.err(trspan, "only a struct or a union without `copy` can have `NoDrop`").label(why);
                    return None;
                }
            }
            if tr == "std::core::Drop" {
                if kind != "struct" {
                    self.err(trspan, "only a struct can have `Drop`")
                        .help("put the data that needs cleaning up into a struct with `impl Drop`");
                    return None;
                }
                if self_ty.is_copy() {
                    self.err(trspan, format!("`{target}` is a `copy struct`, so it cannot have `Drop`"))
                        .label("copies would be cleaned up more than once")
                        .help(format!("declare it as `struct {target}` (without `copy`)"));
                    return None;
                }
            }
            if !self.traits.contains_key(tr) {
                let is_type = self.struct_ids.contains_key(tr) || self.enum_ids.contains_key(tr);
                let e = self.err(trspan, format!("cannot find trait `{tr}`"));
                if is_type {
                    e.label("this is a type, not a trait");
                }
                e.help("built-in traits are `Comparable`, `Equatable` and `Printable`; declare others with `trait Name { ... }`");
                return None;
            }
            let is_indexer = tr == "std::core::Index" || tr == "std::core::IndexMut";
            let value_trait = super::op_traits::VALUE_TRAITS.iter().any(|(n, _)| n == tr) || super::op_traits::BINARY_TRAITS.iter().any(|t| t.0 == tr);
            if value_trait && imp.trait_args.len() != 1 {
                let what = if super::op_traits::BINARY_TRAITS.iter().any(|t| t.0 == tr) { "the type of the right side" } else { "the type of the value" };
                self.err(trspan, format!("`{tr}` needs one type: {what}"))
                    .help(format!("write e.g. `impl {tr}<i32> for {target}`"));
                return None;
            }
            let tparams = self.traits.get(tr).map(|t| t.params.clone()).unwrap_or_default();
            if !tparams.is_empty() {
                if imp.trait_args.len() != tparams.len() {
                    let names: Vec<String> = tparams.iter().map(|(n, _)| n.clone()).collect();
                    self.err(trspan, format!("trait `{tr}` needs {} type argument(s): `{tr}<{}>`", tparams.len(), names.join(", ")))
                        .help(format!("write e.g. `impl {tr}<i32> for {target}`"));
                    return None;
                }
                self.generic_scope.push(scope.clone());
                let resolved: Vec<Type> = imp.trait_args.iter().map(|a| self.resolve_type(a, false, false).map(|t| t.base).unwrap_or(Type::Unknown)).collect();
                self.generic_scope.pop();
                let ps: Vec<GArg> = params.iter().map(|p| garg_of(p.1)).collect();
                // Two impls of the trait for the type that could fit the same arguments: like Rust, an error.
                let own_args = !extra.is_empty();
                let mine: Vec<Type> = ps.iter().filter_map(|a| if let GArg::Type(t) = a { Some(*t) } else { None }).chain(resolved.iter().copied()).collect();
                let clash = |c: &Self, e: &(String, usize, Vec<GArg>, Vec<Type>), mine: &[Type]| {
                    let theirs: Vec<Type> = e.2.iter().filter_map(|a| if let GArg::Type(t) = a { Some(*t) } else { None }).chain(e.3.iter().copied()).collect();
                    (own_args || c.with_extras(&e.3)) && crate::types::types_overlap(&theirs, mine)
                };
                if self.impl_trait_args.iter().any(|e| e.0 == *tr && e.1 == key && clash(self, e, &mine)) {
                    self.err(trspan, format!("`{target}` already has an `impl` of `{}` that may fit the same arguments", tr.rsplit("::").next().unwrap_or(tr)))
                        .help("a parameter in the trait's arguments (`Index<Q>`, `Mix<G<T>>`) fits every type there; keep only one of them (like Rust)");
                    return None;
                }
                if let Some(plain) = crate::types::plain_trait(tr).map(str::to_string) {
                    let short = plain.rsplit("::").next().unwrap_or(&plain).to_string();
                    if self.default_args(self_ty, tr) == resolved {
                        self.err(trspan, format!("`{short}` of these arguments is just `{short}`")).help(format!("write `impl {short} for {target}`"));
                        return None;
                    }
                    let plain_args = self.default_args(self_ty, tr);
                    if let Some(first) = self.trait_impls.get(&(key, plain.clone())).cloned().filter(|_| own_args && crate::types::types_overlap(&plain_args, &resolved)) {
                        self.err(trspan, format!("`{target}` already has an `impl` of `{short}` that may fit the same arguments"))
                            .note(first, "the other impl is here")
                            .help("a parameter in the trait's arguments (`Index<Q>`, `Mix<G<T>>`) fits every type there; keep only one of them (like Rust)");
                        return None;
                    }
                }
                self.impl_args_at.insert(self.impl_infos.len(), (ps.clone(), resolved.clone()));
                self.impl_trait_args.push((tr.clone(), key, ps, resolved.clone()));
                self.register_impl_assoc(imp, tr, key, &params, &scope, resolved);
            } else if !is_indexer && !value_trait {
                if let Some(a) = imp.trait_args.first() {
                    self.err(&a.1, format!("trait `{tr}` takes no type arguments"))
                        .help(format!("write `impl {tr} for {target}`"));
                    return None;
                }
            }
            if tparams.is_empty() {
                self.register_impl_assoc(imp, tr, key, &params, &scope, Vec::new());
            }
            let marked = format!("{tr}{}", crate::types::TRAIT_MARK);
            let plain_args = self.default_args(self_ty, &marked);
            if self.impl_trait_args.iter().any(|e| e.0 == marked && e.1 == key && self.with_extras(&e.3) && crate::types::types_overlap(&plain_args, &e.3)) {
                self.err(trspan, format!("`{target}` already has an `impl` of `{}` that may fit the same arguments", tr.rsplit("::").next().unwrap_or(tr)))
                    .help("a parameter in the trait's arguments (`Index<Q>`, `Mix<G<T>>`) fits every type there; keep only one of them (like Rust)");
                return None;
            }
            // A generic trait: one impl for each list of arguments (`Mul<f64>` and `Mul<Vec2>`).
            let tr_key = if imp.trait_args.is_empty() {
                tr.clone()
            } else {
                format!("{tr}<{}>", imp.trait_args.iter().map(|a| type_expr_text(&a.0)).collect::<Vec<_>>().join(", "))
            };
            if kind == "slice" || kind == "slices" {
                // `impl X for u8[]` next to `impl<T> X for T[]`: both would fit `u8[]` (an error in Rust too).
                let other = self.trait_impls.iter().find(|((k, n), _)| {
                    let (one, all) = ((crate::types::SLICE_KEY..crate::types::ARRAY_KEY).contains(k), *k == crate::types::SLICES_KEY);
                    n.split('<').next() == Some(tr.as_str())
                        && if kind == "slice" { all } else { one }
                        && (tparams.is_empty() || {
                            // (with the elements: `T` of `T[]` is the `u8` of `u8[]` here)
                            let args = |k: usize| {
                                let elem = if k == crate::types::SLICES_KEY { None } else { Type::Slice(k - crate::types::SLICE_KEY).elem() };
                                let with = move |e: &(String, usize, Vec<GArg>, Vec<Type>)| {
                                    let first = elem.or(e.2.iter().find_map(|a| if let GArg::Type(t) = a { Some(*t) } else { None }));
                                    first.into_iter().chain(e.3.iter().copied()).collect::<Vec<Type>>()
                                };
                                self.impl_trait_args.iter().filter(move |e| e.0 == *tr && e.1 == k).map(with).collect::<Vec<_>>()
                            };
                            let mine = args(key).pop().unwrap_or_default();
                            args(*k).iter().any(|h| crate::types::types_overlap(h, &mine))
                        })
                });
                if let Some((_, first)) = other.map(|(k, s)| (k.clone(), s.clone())) {
                    self.err(trspan, format!("`{target}` already has `impl {tr}`: `impl<T> ... for T[]` is for every slice"))
                        .note(first, "the other impl is here")
                        .help("keep only one of them (like Rust)");
                    return None;
                }
            }
            if kind == "tuple" {
                // `impl X for (A, u16)` next to `impl X for (string, B)`: both would fit
                // `(string, u16)` (an error in Rust too).
                let mut mine = vec![self_ty];
                self.generic_scope.push(scope.clone());
                mine.extend(imp.trait_args.iter().map(|a| self.resolve_type(a, false, false).map(|t| t.base).unwrap_or(Type::Unknown)));
                self.generic_scope.pop();
                if let Some((_, _, other, first)) = self.tuple_impls.iter().find(|(t, types, ..)| t == tr && crate::types::types_overlap(types, &mine)).cloned() {
                    let what = if other == *target { format!("`{target}` already has `impl {tr_key}`") } else { format!("`impl {tr} for {target}` and `impl {tr} for {other}` fit the same {}", if matches!(self_ty, Type::Tuple(_)) { "tuple" } else { "type" }) };
                    self.err(trspan, what)
                        .note(first, "the other impl is here")
                        .help("keep only one of them (like Rust)");
                    return None;
                }
                self.tuple_impls.push((tr.clone(), mine, target.clone(), trspan.clone()));
            }
            if let Some(first) = self.trait_impls.get(&(key, tr_key.clone())).cloned() {
                self.err(trspan, format!("`{target}` already has `impl {tr_key}`"))
                    .note(first, "first here");
                return None;
            }
            self.trait_impls.insert((key, tr_key), trspan.clone());
            let bounds: Vec<Vec<String>> = params
                .iter()
                .map(|(_, gp)| match gp {
                    GP::Type(p) => param_bounds(*p),
                    GP::Const(_) => Vec::new(),
                })
                .collect();
            add_impl_rule(tr, key, bounds);
        }
        Some(ImplInfo { owner: target.clone(), template: key, self_ty, params, scope, extra, extra_scope, extra_outer })
    }

    /// The header of `impl<A, B> MyTrait for (A, B)`, of any tuple type: its
    /// parts may be parameters, other types (`(string, u16)`) or both (`(A, u16)`).
    fn tuple_header(&mut self, imp: &ImplBlock, te: &Spanned<TypeExpr>) -> Option<TupleHeader> {
        let target = &imp.target.0;
        if imp.trait_name.is_none() {
            let what = if is_result(&te.0) { "`Result`" } else { "a tuple" };
            self.err(&imp.target.1, format!("{what} cannot get methods of its own: `impl {target}` is not allowed"))
                .help(format!("give it a trait instead: `impl MyTrait for {target} {{ ... }}`, or declare a struct"));
            return None;
        }
        if !matches!(&te.0, TypeExpr::Tuple { .. }) && !is_result(&te.0) {
            self.err(&imp.target.1, format!("an `impl` cannot be written for `{target}`"))
                .help("an `impl` is for a struct, an enum, a built-in type, a tuple, `Result<T, E>`, an array (`T[N]`) or a slice (`Point[]`)");
            return None;
        }
        // Parameters only the trait's arguments use (`impl<Q> Index<Q> for (i32, i32)`)
        // are parameters of the methods, like for a struct.
        let (base, only_trait): (Vec<GenericParam>, Vec<GenericParam>) = imp.generics.iter().cloned().partition(|g| mentions_name(&te.0, &g.name.0));
        if let Some(g) = only_trait.iter().find(|g| !imp.trait_args.iter().any(|a| mentions_name(&a.0, &g.name.0))) {
            self.err(&g.name.1, format!("`{}` is not used by the type `{target}` or the trait's arguments", g.name.0))
                .help("a parameter of an `impl` must appear in the type or in the trait's arguments, otherwise nothing says what it is");
            return None;
        }
        let about_extra = |w: &WhereClause| only_trait.iter().any(|g| g.name.0 == w.param.0 || w.trait_args.iter().flatten().any(|a| mentions_name(&a.0, &g.name.0)));
        let (extra_wheres, wheres): (Vec<WhereClause>, Vec<WhereClause>) = imp.wheres.iter().cloned().partition(about_extra);
        let (params, mut scope) = self.make_generic_params(&base, &wheres, &[], "impl");
        if params.len() != base.len() {
            return None;
        }
        self.generic_scope.push(scope.clone());
        let self_ty = self.resolve_type(te, false, false).map(|t| t.base);
        let mut extra = (Vec::new(), HashMap::default());
        let mut extra_outer = Vec::new();
        if !only_trait.is_empty() {
            self.outer_pending.clear();
            extra = self.make_generic_params(&only_trait, &extra_wheres, &[], "method");
            extra_outer = std::mem::take(&mut self.outer_pending);
        }
        self.generic_scope.pop();
        let self_ty = self_ty?;
        scope.extend(extra.1.clone());
        let (key, order) = crate::types::tuple_target(self_ty, &params.iter().map(|p| garg_of(p.1)).collect::<Vec<_>>());
        // In the order in which `keys_and_args` gives the values.
        let params: Vec<(String, GP)> = order.iter().filter_map(|a| params.iter().find(|p| garg_of(p.1) == *a).cloned()).collect();
        self.tuple_owners.push((target.clone(), self_ty, params.iter().map(|p| (p.0.clone(), garg_of(p.1))).collect()));
        Some(TupleHeader { key, params, scope, self_ty, extra: extra.0, extra_scope: extra.1, extra_outer })
    }

    /// Checks that every `impl Trait for X` has exactly the trait's methods.
    /// `type Error = E;` in an impl: `E` must have what the trait asks of it
    /// (`type Error : Error;`), as generic code counts on it.
    fn check_assoc_bounds(&mut self, imp: &ImplBlock, tr: &str, self_param: usize, info: &ImplInfo, env: &Env) {
        for ((a, _), te) in &imp.assoc {
            let Type::Param(p) = self.projected(self_param, tr, a) else { continue };
            let bounds = param_bounds(p);
            if bounds.is_empty() {
                continue;
            }
            self.generic_scope.push(info.scope.clone());
            let t = self.resolve_type(te, false, false).map(|t| t.base).unwrap_or(Type::Unknown);
            self.generic_scope.pop();
            if t == Type::Unknown {
                continue;
            }
            for b in bounds {
                if b == STATIC && (carries_borrow(t) || !implements(t, &b)) {
                    self.err(&te.1, format!("`{t}` may borrow something that ends, but `trait {tr}` needs `type {a} : 'static`"))
                        .help("a type that owns all it holds is needed here (a `String` instead of a `string`)");
                } else if !implements(t, &b) {
                    self.err(&te.1, format!("`{t}` does not have the trait `{b}`, which `trait {tr}` needs of its `type {a}`"))
                        .help(format!("add `impl {b} for {t} {{ ... }}`"));
                }
            }
            if let Some((of, name, have, want)) = self.wrong_assoc(p, t, env) {
                self.err(&te.1, format!("`{name}` of `{t}` is `{have}`, but `trait {tr}` needs `type {a} : {of}<{name} = {want}>`"));
            }
        }
    }

    pub(super) fn check_trait_impls(&mut self, program: &Program) {
        for (i, imp) in program.impls.iter().enumerate() {
            let Some((tr, trspan)) = &imp.trait_name else { continue };
            let Some(Some(info)) = self.impl_infos.get(i).cloned() else { continue };
            if tr == "std::core::Sliceable" || tr == "std::core::Iterable" {
                self.check_view_impl(imp, tr, &info, trspan);
                continue;
            }
            if tr == "std::core::Deref" || tr == "std::core::DerefMut" {
                self.check_deref_impl(imp, tr, &info, trspan);
                continue;
            }
            let operator = super::op_traits::BINARY_TRAITS.iter().chain(super::op_traits::UNARY_TRAITS.iter()).any(|t| t.0 == tr);
            if operator || super::op_traits::VALUE_TRAITS.iter().any(|(n, _)| n == tr) || tr == super::op_traits::ONE_ACCESS {
                self.check_op_impl(imp, tr, &info, trspan);
                continue;
            }
            if tr == "std::core::Index" || tr == "std::core::IndexMut" {
                self.check_index_impl(imp, tr, &info, trspan);
                continue;
            }
            let Some(t) = self.traits.get(tr) else { continue };
            let self_param = t.self_param;
            let wanted: Vec<(String, MethodSig)> = t.methods.iter().map(|(n, s)| (n.clone(), s.clone())).collect();
            for s in t.supers.clone() {
                if !crate::types::implements(info.self_ty, &s) {
                    self.err(trspan, format!("`{}` needs `{s}` too, because `trait {tr} : {s}`", imp.target.0))
                        .help(format!("add `impl {s} for {} {{ ... }}`", imp.target.0));
                }
            }
            let t = self.traits.get(tr).unwrap();
            let mut env = Env::default();
            env.types.insert(self_param, info.self_ty);
            // `impl Convert<f64> for C`: the trait's `T` is `f64` in its methods.
            let tparams = t.params.clone();
            self.generic_scope.push(info.scope.clone());
            let args: Vec<Type> = imp.trait_args.iter().map(|a| self.resolve_type(a, false, false).map(|t| t.base).unwrap_or(Type::Unknown)).collect();
            self.generic_scope.pop();
            for ((_, p), a) in tparams.iter().zip(&args) {
                env.types.insert(*p, *a);
            }
            self.check_assoc_bounds(imp, tr, self_param, &info, &env);
            // `Self::Output` in the trait is the one of this impl's arguments.
            if !tparams.is_empty() {
                self.bound_args.insert((self_param, tr.clone()), tparams.iter().map(|(_, p)| Type::Param(*p)).collect());
            }
            let self_name = info.self_ty.to_string();
            for (name, sig) in &wanted {
                // The methods of an impl of a generic trait carry its arguments (`mul[f64]`).
                let mname = crate::ast::variant_name(name, &imp.trait_args);
                // Type parameters of the method: the impl's own stand for the trait's, by position.
                let tgen = self.traits.get(tr).and_then(|t| t.method_generics.get(name).cloned()).unwrap_or_default();
                // (those of the `impl` that only the trait's arguments use come first)
                let igen: Vec<(String, GP)> = self.method_generics.get(&(info.template, mname.clone())).map(|g| g.0.iter().skip(info.extra.len()).cloned().collect()).unwrap_or_default();
                let mut env = env.clone();
                if imp.methods.iter().any(|m| m.func.name.0 == mname) && (!tgen.is_empty() || !igen.is_empty()) {
                    let fits = tgen.len() == igen.len()
                        && tgen.iter().zip(&igen).all(|((_, a), (_, b))| match (a, b) {
                            (GP::Type(x), GP::Type(y)) => param_bounds(*y).iter().all(|bd| param_bounds(*x).contains(bd)),
                            _ => false,
                        });
                    let mut names = env.clone();
                    for ((_, a), (_, b)) in tgen.iter().zip(&igen) {
                        if let (GP::Type(x), GP::Type(y)) = (a, b) {
                            names.types.insert(*x, Type::Param(*y));
                        }
                    }
                    // `where I : Iterator<Item = T>`: the impl may not ask for another type.
                    let fits = fits
                        && tgen.iter().zip(&igen).all(|((_, a), (_, b))| match (a, b) {
                            (GP::Type(x), GP::Type(y)) => {
                                let asked: Vec<_> = self.bound_assoc.iter().filter(|(k, _)| k.0 == *y).map(|(k, t)| (k.1.clone(), k.2.clone(), *t)).collect();
                                asked.into_iter().all(|(tr, n, have)| {
                                    let want = self.bound_assoc.get(&(*x, tr, n)).copied();
                                    want.is_some_and(|w| self.subst_type(w, &names) == have)
                                })
                            }
                            _ => true,
                        });
                    if !fits {
                        let m = imp.methods.iter().find(|m| m.func.name.0 == mname).unwrap();
                        self.err(&m.func.name.1, format!("method `{name}` does not match trait `{tr}`: it must have the same type parameters"))
                            .help("write the type parameters as in the trait (`fn name<H>(...) where H : Hasher`); an impl may not ask for more traits than the trait does");
                        continue;
                    }
                    for ((_, a), (_, b)) in tgen.iter().zip(&igen) {
                        if let (GP::Type(x), GP::Type(y)) = (a, b) {
                            env.types.insert(*x, Type::Param(*y));
                        }
                    }
                }
                let want = MethodSig {
                    receiver: sig.receiver,
                    params: sig.params.iter().map(|p| self.subst_ty(*p, &env)).collect(),
                    ret: self.subst_ty(sig.ret, &env),
                };
                let shown = Self::method_text(name, &want);
                let Some(m) = imp.methods.iter().find(|m| m.func.name.0 == mname) else {
                    if self.traits.get(tr).is_some_and(|t| t.defaults.contains(name)) {
                        // The trait's default body is used for this type.
                        let key = (info.template, mname.clone());
                        if self.methods.contains_key(&key) {
                            self.err(trspan, format!("`{}` already has a method `{name}`, so the default of trait `{tr}` cannot be added", imp.target.0))
                                .help(format!("move `{name}` into this `impl {tr} for {}`", imp.target.0));
                            continue;
                        }
                        self.methods.insert(key.clone(), want.clone());
                        self.method_impl.insert(key.clone(), i);
                        if !info.extra.is_empty() || !tgen.is_empty() {
                            // Its parameters are found at each call, like in a method the impl writes.
                            let mut all = info.extra.clone();
                            all.extend(tgen.iter().cloned());
                            let mut scope = info.extra_scope.clone();
                            scope.extend(Self::params_scope(&tgen));
                            self.method_generics.insert(key.clone(), (all, scope));
                            if !info.extra_outer.is_empty() {
                                self.method_outer.insert(key, info.extra_outer.clone());
                            }
                        }
                        // A variadic default (`format<Args...>(mut this, const string fmt, Args... args)`).
                        let (to, from) = (format!("{}::{mname}", imp.target.0), format!("{tr}::{name}"));
                        for map in [&mut self.fn_packs, &mut self.format_fns] {
                            if let Some(&i) = map.get(&from) {
                                map.insert(to.clone(), i);
                            }
                        }
                        if let Some(at) = self.const_params.get(&from).cloned() {
                            self.const_params.insert(to.clone(), at);
                        }
                        self.default_methods.push((to, from));
                        continue;
                    }
                    if !(tr == "std::core::Printable" && imp.methods.iter().any(|m| m.func.name.0 == "toString")) {
                        self.err(trspan, format!("`impl {tr} for {}` is missing the method `{name}`", imp.target.0))
                            .help(format!("add `{shown} {{ ... }}`"));
                    }
                    continue;
                };
                let Some(have) = self.methods.get(&(info.template, mname.clone())).cloned() else { continue };
                // An impl may need less than the trait: `this` where the trait has `mut this`.
                let receiver_ok = have.receiver == want.receiver || (want.receiver == Some(Mode::Mut) && have.receiver == Some(Mode::Read));
                let same = receiver_ok
                    && have.params.len() == want.params.len()
                    && have.params.iter().zip(&want.params).all(|(a, b)| a == b)
                    && have.ret == want.ret;
                if !same && crate::assoc_consts::is_const_name(&mname) {
                    let ty = shown.split(" fn ").next().unwrap_or_default();
                    self.err(&m.func.name.1, format!("the constant `{name}` has another type than in trait `{tr}`"))
                        .label(format!("for `{self_name}` it must be `const {} {name}`", ty.strip_prefix("own ").unwrap_or(ty)));
                    continue;
                }
                if !same {
                    self.err(&m.func.name.1, format!("method `{name}` does not match trait `{tr}`"))
                        .label(format!("for `{self_name}` it must be `{shown}`"))
                        .help("the receiver (`this` / `mut this` / `own this`), the parameters and the return type must be exactly as in the trait (only `this` may stand for `mut this`)");
                }
            }
            for m in &imp.methods {
                if !wanted.iter().any(|(n, _)| n == crate::ast::base_method_name(&m.func.name.0)) {
                    if tr == "std::core::Printable" && m.func.name.0 == "toString" {
                        self.err(&m.func.name.1, "`Printable` has the method `write`, not `toString`")
                            .label("`toString()` now comes automatically from `write`")
                            .help("write `void fn write(this, mut Writer out) { out.format(\"...\", this.x); }` – `out.write(value)` adds one value, `out.format(text, args...)` formatted text");
                        continue;
                    }
                    let e = self.err(&m.func.name.1, format!("`{}` is not a method of trait `{tr}`", crate::ast::base_method_name(&m.func.name.0)));
                    if imp.target_tuple.is_some() {
                        e.help("a tuple and a `Result` have only the methods of their traits: put it into another trait");
                        continue;
                    }
                    e.help(format!("put it into a separate `impl {} {{ ... }}`", imp.target.0));
                }
            }
        }
    }

    /// `impl Sliceable` (`T[] fn slice(this)`) and `impl Iterable` (`X fn iter(this)`,
    /// where `foreach` can go through `X`).
    fn check_view_impl(&mut self, imp: &ImplBlock, tr: &str, info: &ImplInfo, trspan: &Span) {
        let (name, shown) = if tr == "std::core::Sliceable" { ("slice", "T[] fn slice(this)") } else { ("iter", "own List<T, N> fn iter(this)") };
        let target = &imp.target.0;
        if tr == "std::core::Sliceable" && !matches!(info.self_ty, Type::Struct(_)) {
            self.err(trspan, "only a struct can have `Sliceable`")
                .help("the elements must be stored in the struct (e.g. in an array field)");
            return;
        }
        for m in &imp.methods {
            if m.func.name.0 != name {
                self.err(&m.func.name.1, format!("`{}` is not a method of trait `{tr}`", m.func.name.0))
                    .help(format!("`{tr}` has only `{shown}`; put other methods into a separate `impl {target} {{ ... }}`"));
            }
        }
        let Some(m) = imp.methods.iter().find(|m| m.func.name.0 == name) else {
            self.err(trspan, format!("`impl {tr} for {target}` is missing the method `{name}`"))
                .help(format!("add `{shown} {{ ... }}`"));
            return;
        };
        let Some(have) = self.methods.get(&(info.template, name.to_string())).cloned() else { return };
        if have.receiver != Some(Mode::Read) || !have.params.is_empty() {
            self.err(&m.func.name.1, format!("method `{name}` does not match trait `{tr}`"))
                .label(format!("it must be `{shown}`"))
                .help("it takes only `this` (read only)");
            return;
        }
        if tr == "std::core::Sliceable" {
            if !matches!(have.ret.base, Type::Slice(_)) || have.ret.reference != RefKind::Shared {
                self.err(&m.func.ret.1, "`slice` must return a read-only slice of the struct's elements")
                    .label(format!("it must be `{shown}`"))
                    .help("e.g. `T[] fn slice(this) { return this.items[0..<this.count]; }`");
            }
        } else if have.ret.base == Type::Unknown {
        } else if self.view_elem(have.ret.base).is_none() && self.iterator_item(have.ret.base).is_none() {
            self.err(&m.func.ret.1, format!("`foreach` cannot go through `{}`, so `iter` cannot return it", have.ret.base))
                .help("return an array, a slice, a struct with `impl Sliceable` (e.g. a `List`) or an `Iterator`");
        }
    }

    /// `i32 fn compare(this, Point other)` – a method header as written.
    fn method_text(name: &str, sig: &MethodSig) -> String {
        let mut parts = Vec::new();
        match sig.receiver {
            Some(Mode::Read) => parts.push("this".to_string()),
            Some(Mode::Mut) => parts.push("mut this".to_string()),
            Some(Mode::Own) => parts.push("own this".to_string()),
            None => {}
        }
        for (i, p) in sig.params.iter().enumerate() {
            let n = ["other", "b", "c", "d"].get(i).unwrap_or(&"x");
            parts.push(format!("{} {n}", p.param_string()));
        }
        let ret = match sig.ret.reference {
            RefKind::None if !sig.ret.base.is_copy() && sig.ret.base != Type::Void => format!("own {}", sig.ret.base),
            RefKind::Mut => format!("mut {}", sig.ret.base),
            _ => sig.ret.base.to_string(),
        };
        format!("{ret} fn {name}({})", parts.join(", "))
    }

    // ----- uses ------------------------------------------------------------------

    /// Where the method `name` of a type is: its key in the method tables and
    /// the arguments for the parameters of its `impl`. A slice has the methods
    /// of `impl X for u8[]` and those of `impl<T> X for T[]`.
    pub(super) fn method_at(&self, t: Type, name: &str) -> Option<(usize, Vec<GArg>)> {
        crate::types::keys_and_args(t).into_iter().find(|(k, _)| self.methods.contains_key(&(*k, name.to_string())))
    }

    /// The type in the full name of a method: the target of its `impl` (`T[]`
    /// for `i32[]` with `impl<T> X for T[]`).
    pub(super) fn method_owner(&self, t: Type, name: &str) -> String {
        self.method_at(t, name)
            .and_then(|(k, _)| self.method_impl.get(&(k, name.to_string())))
            .and_then(|&i| self.impl_infos.get(i)?.as_ref())
            .map(|i| i.owner.clone())
            .unwrap_or_else(|| self.base_type_name(t))
    }

    /// The key of `method_at`.
    pub(super) fn method_key(&self, t: Type, name: &str) -> Option<usize> {
        self.method_at(t, name).map(|m| m.0)
    }

    /// A method of a struct or an enum (also of a generic one, with its arguments put in).
    pub(super) fn type_method(&mut self, t: Type, name: &Spanned<String>, span: &Span) -> Option<MethodSig> {
        let (mut template, mut args) = self.method_at(t, &name.0).unwrap_or((usize::MAX, Vec::new()));
        let sig = match self.methods.get(&(template, name.0.clone())).cloned() {
            Some(sig) => sig,
            None => {
                // A method of a blanket impl (`impl<T> Borrow<T> for T`), with `T` = this type.
                let (tr, owner) = self.blanket_methods.get(&name.0).cloned()?;
                if !crate::types::blanket_applies(t, &tr) {
                    return None;
                }
                template = crate::types::BLANKET_KEY;
                args = vec![GArg::Type(t)];
                self.slice_methods.insert((name.1.start, name.1.end), owner);
                self.methods.get(&(template, name.0.clone())).cloned()?
            }
        };
        let tname = self.method_owner(t, &name.0);
        if crate::defs::enabled() {
            crate::defs::record(&name.1, crate::defs::Target::Method(tname.clone(), name.0.clone()));
        }
        self.check_method_vis(&tname, name);
        let Some(&i) = self.method_impl.get(&(template, name.0.clone())) else {
            return Some(sig);
        };
        let Some(Some(info)) = self.impl_infos.get(i).cloned() else {
            return Some(sig);
        };
        if info.params.is_empty() {
            return Some(sig);
        }
        let env = Self::env_of(&info.params, &args);
        let owner = format!("the `impl` of method `{}`", name.0);
        self.check_bounds(&info.params, &env, span, &owner);
        let ret = self.subst_ty(sig.ret, &env);
        if matches!(sig.ret.base, Type::Ref(_)) && ret.is_ref() {
            self.ref_rets.insert((span.start, span.end));
        }
        if sig.ret.is_ref() && !ret.is_ref() {
            self.value_results.insert((span.start, span.end));
        }
        if !super::shows_borrow(sig.ret.base) && carries_borrow(ret.base) {
            self.content_results.insert((span.start, span.end));
        }
        Some(MethodSig {
            receiver: sig.receiver,
            params: sig.params.iter().map(|p| self.subst_ty(*p, &env)).collect(),
            ret,
        })
    }

    /// The elements of a value used like an array: of an array or a slice, or
    /// of a struct with `impl Sliceable` (the elements of its `slice()`).
    pub(super) fn view_elem(&mut self, t: Type) -> Option<Type> {
        if let Some(e) = t.elem() {
            return Some(e);
        }
        let Type::Struct(sid) = t else { return None };
        if let Some(e) = self.view_cache.get(&sid) {
            return Some(*e);
        }
        let e = match self.plain_method_ret(t, "slice", "std::core::Sliceable") {
            Some(ret) => ret.elem()?,
            None => {
                // Through `Deref` (`TABLE[3]` on a `LazyLock<i32[256]>`).
                let inner = self.deref_target(t)?;
                let e = self.view_elem(inner)?;
                self.deref_views.insert(sid);
                e
            }
        };
        self.view_cache.insert(sid, e);
        Some(e)
    }

    /// `view_elem` for code that cannot compute it (filled by earlier checks).
    pub(super) fn cached_view(&self, t: Type) -> Option<Type> {
        match t {
            Type::Struct(sid) => self.view_cache.get(&sid).copied(),
            _ => None,
        }
    }

    /// The elements `foreach` gets from a value with `impl Iterable`: those of
    /// what its `iter()` returns.
    pub(super) fn iter_elem(&mut self, t: Type, _span: &Span) -> Option<Type> {
        if !matches!(t, Type::Struct(_) | Type::Enum(_)) {
            return None;
        }
        let ret = self.plain_method_ret(t, "iter", "std::core::Iterable")?;
        if ret == t {
            return None;
        }
        self.view_elem(ret)
    }

    /// The values an `Iterator` gives: `Item` of its `next()` (`Option<Item>`).
    pub(super) fn iterator_item(&mut self, t: Type) -> Option<Type> {
        if let Type::Param(p) = t {
            // `where I : Iterator`: `I::Item`.
            return param_bounds(p).iter().any(|b| b == "std::core::Iterator").then(|| self.projected(p, "std::core::Iterator", "Item"));
        }
        if !matches!(t, Type::Struct(_) | Type::Enum(_)) {
            return None;
        }
        let ret = self.plain_method_ret(t, "next", "std::core::Iterator")?;
        let Type::Enum(eid) = ret else { return None };
        match enum_instance_of(eid)?.1.first()? {
            GArg::Type(item) => Some(*item),
            _ => None,
        }
    }

    /// `foreach` over an `Iterator`, or over a value whose `Iterable::iter()`
    /// gives one: the values, and whether `iter()` is called first.
    pub(super) fn loop_iterator(&mut self, t: Type) -> Option<(Type, bool)> {
        if self.view_elem(t).is_some() {
            return None;
        }
        if let Some(item) = self.iterator_item(t) {
            return Some((item, false));
        }
        if !matches!(t, Type::Struct(_) | Type::Enum(_)) {
            return None;
        }
        let ret = self.plain_method_ret(t, "iter", "std::core::Iterable")?;
        if ret == t || self.view_elem(ret).is_some() {
            return None;
        }
        self.iterator_item(ret).map(|i| (i, true))
    }

    /// The return type of a method that a type has through a built-in trait
    /// (with the arguments of a generic type put in), without any checks.
    pub(super) fn plain_method_ret(&mut self, t: Type, method: &str, tr: &str) -> Option<Type> {
        if !crate::types::has_impl(t, tr) {
            return None;
        }
        let (template, args) = self.method_at(t, method)?;
        let sig = self.methods.get(&(template, method.to_string())).cloned()?;
        let info = self.method_impl.get(&(template, method.to_string())).and_then(|&i| self.impl_infos.get(i).cloned().flatten());
        Some(match info {
            Some(info) if !info.params.is_empty() => {
                let env = Self::env_of(&info.params, &args);
                self.subst_type(sig.ret.base, &env)
            }
            _ => sig.ret.base,
        })
    }

    /// `Color::count` / `Color::fromIndex` without a variant or function of that name.
    pub(super) fn is_enum_builtin(&self, ty: &Spanned<String>, variant: &Spanned<String>) -> bool {
        if !matches!(variant.0.as_str(), "count" | "fromIndex") {
            return false;
        }
        let Some(&eid) = self.enum_ids.get(&ty.0) else { return false };
        !self.enums[&eid].variants.iter().any(|v| v.name == variant.0)
            && !self.methods.contains_key(&(crate::types::ENUM_KEY + eid, variant.0.clone()))
    }

    /// `E::count()` – the number of variants; `E::fromIndex(i)` – the variant at
    /// position `i` (counted from 0 in the order they are declared).
    pub(super) fn enum_builtin_static(&mut self, src: &str, t: Type, method: &Spanned<String>, args: &[Spanned<Expr>], span: &Span, is_param: bool) -> (Ty, Vec<Origin>) {
        if !crate::types::implements(t, "std::core::Enum") {
            self.err(span, format!("`{src}::{}` exists only for enums whose variants carry no data", method.0));
            self.check_args_read(args);
            return unknown();
        }
        let want = if method.0 == "count" { 0 } else { 1 };
        if args.len() != want {
            let e = self.err(span, format!("`{src}::{}` takes {want} argument{}, but {} were given", method.0, if want == 1 { "" } else { "s" }, args.len()));
            e.help(if want == 0 { format!("write `{src}::count()`") } else { format!("e.g. `{src}::fromIndex(0)` is the first variant") });
            self.check_args_read(args);
            return unknown();
        }
        for a in args {
            let at = self.check_expr(a, Some(Ty::value(Type::Usize)), Ctx::Read);
            self.take_origins();
            if !at.is_unknown() && !at.base.is_int() {
                self.err(&a.1, format!("`{src}::fromIndex` takes an integer, this is `{at}`"));
            }
        }
        if !is_param {
            self.rt_enum_arg(t);
        }
        self.enum_statics.insert((span.start, span.end), (method.0.clone(), src.to_string(), is_param));
        plain(if method.0 == "count" { Type::Usize } else { t })
    }

    /// The parameters of a generic struct that the interpreter keeps after the
    /// fields of a value: `Enum` types, and numbers that are no length of a field.
    pub(super) fn kept_params(g: &GenericStruct) -> Vec<GP> {
        let kept = |(k, gp): &(usize, GP)| match gp {
            GP::Type(p) => g.statics.contains(k) || param_bounds(*p).iter().any(|b| b == "std::core::Enum"),
            GP::Const(c) => !g.const_fields.iter().any(|(c2, _)| c2 == c),
        };
        g.params.iter().map(|(_, gp)| *gp).enumerate().filter(kept).map(|x| x.1).collect()
    }

    /// What the interpreter keeps after the fields of a value of this struct.
    pub(super) fn kept_args(&mut self, sid: usize) -> Vec<ConstArg> {
        let Some((template, gargs)) = instance_of(sid) else { return Vec::new() };
        let Some(g) = self.struct_names.get(&template).and_then(|n| self.generic_structs.get(n)).cloned() else { return Vec::new() };
        let kept = Self::kept_params(&g);
        let mut out = Vec::new();
        for (k, ((_, gp), arg)) in g.params.iter().zip(&gargs).enumerate() {
            if !kept.contains(gp) {
                continue;
            }
            match arg {
                GArg::Type(t) if g.statics.contains(&k) => out.push(self.rt_type_arg(*t)),
                GArg::Type(t) => out.extend(self.rt_enum_arg(*t)),
                GArg::Len(n) => out.push(match len_param(*n) {
                    Some(c) => ConstArg::Param(const_param(c).0),
                    None => ConstArg::Value(*n as i128),
                }),
            }
        }
        out
    }

    /// For a literal of a generic struct: what the interpreter keeps after the fields.
    pub(super) fn record_struct_targs(&mut self, sid: usize, span: &Span) {
        let out = self.kept_args(sid);
        if !out.is_empty() {
            self.struct_targs.insert((span.start, span.end), out);
        }
    }

    /// Whether a struct has a field with this name.
    pub(super) fn has_field(&self, t: Type, field: &str) -> bool {
        matches!(t, Type::Struct(sid) if self.field_ty(sid, field).is_some())
    }

    /// A method of a type parameter, from the traits in its `where`.
    /// The type parameters of a trait method reached through a bound of `p` (`H` of `hash<H>`).
    pub(super) fn param_method_generics(&self, p: usize, name: &str) -> Option<Vec<(String, GP)>> {
        param_bounds(p).iter().find_map(|b| self.traits.get(b).and_then(|t| t.method_generics.get(name).cloned()))
    }

    pub(super) fn param_method(&mut self, p: usize, name: &str, span: &Span) -> Option<MethodSig> {
        let mut bounds = param_bounds(p);
        if let Some(b) = self.bound_choice.take().filter(|b| bounds.contains(b)) {
            bounds = vec![b];
        }
        for b in bounds {
            let Some(tr) = self.traits.get(&b) else { continue };
            let Some((_, sig)) = tr.methods.iter().find(|(n, _)| n == name) else { continue };
            let sig = sig.clone();
            let mut env = Env::default();
            env.types.insert(tr.self_param, Type::Param(p));
            if let Some(args) = self.bound_args.get(&(p, b.clone())).cloned() {
                for ((_, tp), a) in tr.params.iter().zip(&args) {
                    env.types.insert(*tp, *a);
                }
                // With type parameters among them (`K : Borrow<Q>`), the program
                // puts in their types where it runs (see `const_args`).
                if !args.iter().any(|a| matches!(a, Type::Unknown)) {
                    let text: Vec<String> = args.iter().map(|a| a.to_string()).collect();
                    self.variant_hints.insert((span.start, span.end), text.join(", "));
                    if crate::types::plain_trait(&b).is_some() {
                        let plain: Vec<String> = self.default_args(Type::Param(p), &b).iter().map(|a| a.to_string()).collect();
                        self.variant_defaults.insert((span.start, span.end), plain.join(", "));
                    }
                }
            }
            let ret = self.subst_ty(sig.ret, &env);
            if matches!(sig.ret.base, Type::Ref(_)) && ret.is_ref() {
                self.ref_rets.insert((span.start, span.end));
            }
            if sig.ret.is_ref() && !ret.is_ref() {
                self.value_results.insert((span.start, span.end));
            }
            return Some(MethodSig {
                receiver: sig.receiver,
                params: sig.params.iter().map(|x| self.subst_ty(*x, &env)).collect(),
                ret,
            });
        }
        None
    }

    /// `type Output = Vec2;` in an impl: every associated type of the trait, once.
    fn register_impl_assoc(&mut self, imp: &ImplBlock, tr: &str, key: usize, params: &[(String, GP)], scope: &HashMap<String, GScope>, targs: Vec<Type>) {
        let want = self.traits.get(tr).map(|t| t.assoc.clone()).unwrap_or_default();
        let target = &imp.target.0;
        for ((a, aspan), _) in &imp.assoc {
            if !want.contains(a) {
                self.err(aspan, format!("trait `{tr}` has no associated type `{a}`"));
            }
        }
        for a in &want {
            let given: Vec<&(Spanned<String>, Spanned<TypeExpr>)> = imp.assoc.iter().filter(|x| x.0 .0 == *a).collect();
            let Some((_, te)) = given.first() else {
                self.err(&imp.target.1, format!("`impl {tr} for {target}` is missing `type {a} = ...;`"))
                    .help(format!("say which type `{a}` is for `{target}`, e.g. `type {a} = {target};`"));
                continue;
            };
            if let Some(d) = given.get(1) {
                self.err(&d.0 .1, format!("`type {a}` is given twice"));
            }
            self.generic_scope.push(scope.clone());
            let t = self.resolve_type(te, false, false).map(|t| t.base).unwrap_or(Type::Unknown);
            self.generic_scope.pop();
            let ps: Vec<GArg> = params.iter().map(|p| garg_of(p.1)).collect();
            self.impl_assoc.push((tr.to_string(), key, ps, a.clone(), t, targs.clone()));
        }
    }

    /// The type parameter that stands for `T::name` of trait `tr`.
    pub(super) fn projection(&mut self, base: usize, tr: &str, name: &str) -> usize {
        let key = (base, tr.to_string(), name.to_string());
        if let Some(&p) = self.proj_ids.get(&key) {
            return p;
        }
        let p = register_param(&format!("{}::{name}", param_name(base)));
        self.proj_ids.insert(key.clone(), p);
        self.projections.insert(p, key);
        crate::types::set_projected_from(p, base, tr, name);
        self.bound_projection(p, &base, tr, name);
        p
    }

    /// The type `T::name` of trait `tr`: the one a bound asks for
    /// (`where T : Iterator<Item = u8>`), else a parameter that stands for it.
    pub(super) fn projected(&mut self, base: usize, tr: &str, name: &str) -> Type {
        match self.bound_assoc.get(&(base, tr.to_string(), name.to_string())) {
            Some(t) => *t,
            None => Type::Param(self.projection(base, tr, name)),
        }
    }

    /// `T::Output` written in a type: the associated type of the trait of `T` that has it.
    pub(super) fn assoc_of_param(&mut self, p: usize, tn: &str, name: &str, span: &Span) -> Option<Type> {
        let mut found: Vec<String> = param_bounds(p).into_iter().filter(|b| self.traits.get(b).is_some_and(|t| t.assoc.iter().any(|a| a == name))).collect();
        // `Self::Output` inside a trait.
        if found.is_empty() {
            if let Some((tr, _)) = self.traits.iter().find(|(_, t)| t.self_param == p && t.assoc.iter().any(|a| a == name)) {
                found.push(tr.clone());
            }
        }
        match found.len() {
            1 => Some(self.projected(p, &found[0], name)),
            0 => {
                self.err(span, format!("`{tn}` has no associated type `{name}`"))
                    .help(format!("it comes from a trait with `type {name};`: add `where {tn} : ...`"));
                None
            }
            _ => {
                self.err(span, format!("`{tn}::{name}` is unclear: `{name}` is in {}", found.join(" and ")))
                    .help("require only one of these traits (choosing one is not supported yet)");
                None
            }
        }
    }

    /// The associated type `name` of trait `tr` for a type (`Vec2` → its
    /// `type Output = ...`); `want`: of the impl for these trait arguments
    /// (when the type has several impls of a generic trait).
    pub(super) fn assoc_type_for(&mut self, t: Type, tr: &str, name: &str, want: Option<&[Type]>) -> Option<Type> {
        let blanket = crate::types::blanket_applies(t, tr);
        if let Type::Param(p) = t {
            if !blanket || param_bounds(p).iter().any(|b| b == tr) {
                return Some(self.projected(p, tr, name));
            }
        }
        let keys = crate::types::keys_and_args(t);
        let all: Vec<_> = self.impl_assoc.iter().filter(|e| e.0 == tr && keys.iter().any(|k| k.0 == e.1) && e.3 == name).cloned().collect();
        if all.is_empty() && blanket {
            // `impl<I> IntoIterator for I where I : Iterator`: with `I` = this type.
            let (_, _, ps, _, at, _) = self.impl_assoc.iter().find(|e| e.0 == tr && e.1 == crate::types::BLANKET_KEY && e.3 == name).cloned()?;
            let mut env = Env::default();
            if let Some(GArg::Type(Type::Param(p))) = ps.first() {
                env.types.insert(*p, t);
            }
            return Some(self.subst_type(at, &env));
        }
        // The values of the impl's parameters.
        let env_for = |key: usize, ps: &[GArg]| Self::args_env(ps, keys.iter().find(|k| k.0 == key).map(|k| k.1.as_slice()).unwrap_or_default());
        if let Some(w) = want {
            for (_, key, ps, _, at, targs) in &all {
                let env = env_for(*key, ps);
                let have: Vec<Type> = targs.iter().map(|x| self.subst_type(*x, &env)).collect();
                if let Some(own) = self.fit_args(&have, w) {
                    let at = self.subst_type(*at, &env);
                    return Some(self.subst_type(at, &own));
                }
            }
            if all.len() > 1 {
                return None;
            }
        }
        let (_, key, ps, _, at, _) = all.into_iter().next()?;
        let env = env_for(key, &ps);
        Some(self.subst_type(at, &env))
    }

    /// The parameters of an `impl` with these values.
    fn args_env(params: &[GArg], args: &[GArg]) -> Env {
        let mut env = Env::default();
        for (p, a) in params.iter().zip(args) {
            match (p, a) {
                (GArg::Type(Type::Param(p)), GArg::Type(t)) => drop(env.types.insert(*p, *t)),
                (GArg::Len(p), GArg::Len(n)) => drop(len_param(*p).map(|c| env.lens.insert(c, *n))),
                _ => {}
            }
        }
        env
    }

    /// Whether these arguments of a trait use parameters that only they have
    /// (`Equatable<List<T, N>>` of `impl<T, usize N> ... for Text`).
    fn with_extras(&self, args: &[Type]) -> bool {
        args.iter().any(|t| self.impl_extras.iter().any(|p| crate::types::mentions_arg(*t, *p)))
    }

    /// Whether the arguments of a trait in an `impl` (`[List<T, N>]`) are those
    /// wanted (`[List<i32, 4>]`), with the values of the parameters only they use.
    pub(super) fn fit_args(&self, have: &[Type], want: &[Type]) -> Option<Env> {
        if have == want {
            return Some(Env::default());
        }
        if have.len() != want.len() {
            return None;
        }
        let used: Vec<GArg> = self.impl_extras.iter().copied().filter(|p| have.iter().any(|t| crate::types::mentions_arg(*t, *p))).collect();
        if used.is_empty() {
            return None;
        }
        let found = crate::types::match_types(have, want, &used)?;
        let ok = used.iter().zip(&found).all(|(p, v)| match (p, v) {
            (GArg::Type(Type::Param(p)), GArg::Type(v)) => param_bounds(*p).iter().all(|b| implements(*v, b)),
            _ => true,
        });
        ok.then(|| Self::args_env(&used, &found))
    }

    /// The type arguments of the generic trait `tr` in every impl a type has
    /// (`impl Mul<f64>` and `impl Mul<Vec2>` give `[[f64], [Vec2]]`).
    /// The method `name` of the impl of `(value as Trait<args>)` for `t`.
    pub(super) fn variant_of(&mut self, t: Type, tr: &str, name: &str, args: &[Type]) -> Option<String> {
        self.method_variants(t, name).into_iter().find(|v| {
            let gargs = crate::types::keys_and_args(t).into_iter().map(|(k, a)| (k, a)).chain([(crate::types::BLANKET_KEY, vec![GArg::Type(t)])]);
            gargs.into_iter().any(|(k, gargs)| {
                let Some(&i) = self.method_impl.get(&(k, v.clone())) else { return false };
                if self.impl_traits.get(i).cloned().flatten().as_deref() != Some(tr) {
                    return false;
                }
                let Some((ps, have)) = self.impl_args_at.get(&i).cloned() else { return false };
                let env = Self::args_env(&ps, &gargs);
                let have: Vec<Type> = have.iter().map(|a| self.subst_type(*a, &env)).collect();
                self.fit_args(&have, args).is_some()
            })
        })
    }

    pub(super) fn trait_args_of(&mut self, t: Type, tr: &str) -> Vec<Vec<Type>> {
        let mut out = self.written_trait_args(t, tr);
        // `Equatable` is `Equatable<Self>`.
        if t != Type::Unknown && crate::types::plain_trait(tr).is_some_and(|plain| implements(t, plain)) {
            out.push(self.default_args(t, tr));
        }
        out
    }

    /// The default type arguments of a trait for the type `t`.
    fn default_args(&mut self, t: Type, tr: &str) -> Vec<Type> {
        let Some(info) = self.traits.get(tr) else { return Vec::new() };
        let mut env = Env::default();
        env.types.insert(info.self_param, t);
        let args = info.default_args.clone();
        let params: Vec<usize> = info.params.iter().map(|p| p.1).collect();
        let mut out = Vec::new();
        // (a default may use the parameters before it)
        for (i, a) in args.into_iter().enumerate() {
            let a = self.subst_type(a, &env);
            if let Some(p) = params.get(i) {
                env.types.insert(*p, a);
            }
            out.push(a);
        }
        out
    }

    /// The names of the plain declarations of the traits with defaults that have this method.
    fn default_traits_with(&self, method: &str) -> Vec<String> {
        self.traits
            .iter()
            .filter(|(_, t)| t.methods.iter().any(|(n, _)| n == method))
            .filter_map(|(n, _)| crate::types::plain_trait(n).map(str::to_string))
            .collect()
    }

    /// `u.equals(v)`, `u == v` where a built-in type has the plain trait by itself, and
    /// its impls are of the same trait with other arguments: whether `v` is for the built-in one.
    pub(super) fn wants_builtin(&mut self, t: Type, method: &str, args: &[Spanned<Expr>]) -> bool {
        let [arg] = args else { return false };
        if self.method_at(t, method).is_some() || self.method_variants(t, method).is_empty() {
            return false;
        }
        let of_defaults = self.default_traits_with(method).into_iter().find(|tr| implements(t, tr));
        let Some(tr) = of_defaults else { return false };
        let have = self.written_trait_args(t, &format!("{tr}{}", crate::types::TRAIT_MARK));
        let quiet = std::mem::replace(&mut self.peek_quiet, true);
        let at = self.peek_type(&strip_marker(arg)).base;
        self.peek_quiet = quiet;
        !have.iter().any(|h| self.fit_args(h, &[at]).is_some() || h.first().is_some_and(|w| matches!((w, at), (Type::Slice(_), Type::Array(_)) if w.elem() == at.elem())))
    }

    /// The bound of a type parameter whose method `name` takes these arguments,
    /// when several of its bounds have such a method.
    pub(super) fn pick_bound(&mut self, p: usize, name: &str, args: &[Spanned<Expr>]) -> Option<String> {
        let with: Vec<String> = param_bounds(p).into_iter().filter(|b| self.traits.get(b).is_some_and(|t| t.methods.iter().any(|(n, _)| n == name))).collect();
        if with.len() < 2 {
            return None;
        }
        let quiet = std::mem::replace(&mut self.peek_quiet, true);
        let types: Vec<Type> = args.iter().map(|a| self.peek_type(&strip_marker(a)).base).collect();
        self.peek_quiet = quiet;
        with.into_iter().find(|b| {
            let Some(tr) = self.traits.get(b) else { return false };
            let Some((_, sig)) = tr.methods.iter().find(|(n, _)| n == name) else { return false };
            let mut env = Env::default();
            env.types.insert(tr.self_param, Type::Param(p));
            for ((_, tp), a) in tr.params.iter().zip(self.bound_args.get(&(p, b.clone())).into_iter().flatten()) {
                env.types.insert(*tp, *a);
            }
            let want: Vec<Type> = sig.params.iter().map(|x| x.base).collect();
            want.len() == types.len() && want.into_iter().zip(&types).all(|(w, a)| *a == Type::Unknown || self.subst_type(w, &env) == *a)
        })
    }

    /// `a == b` of different types: the method of `a` that compares them
    /// (`impl Equatable<B> for A`), by its name.
    pub(super) fn equals_of(&mut self, a: Type, b: Type, span: &Span) -> Option<String> {
        let tr = format!("std::core::Equatable{}", crate::types::TRAIT_MARK);
        let have = self.trait_args_of(a, &tr);
        if !have.iter().any(|h| self.fit_args(h, &[b]).is_some()) {
            return None;
        }
        if let Type::Param(_) = a {
            return Some("equals".to_string());
        }
        let at = span.clone();
        self.method_variants(a, "equals").into_iter().find(|v| {
            self.type_method(a, &(v.clone(), at.clone()), &at).is_some_and(|s| s.params.first().is_some_and(|p| self.fit_args(&[p.base], &[b]).is_some()))
        })
    }

    /// `list == [1, 2]`: the slice type that `t` can be compared with, for the literal.
    pub(super) fn equals_slice(&mut self, t: Type) -> Option<Type> {
        let tr = format!("std::core::Equatable{}", crate::types::TRAIT_MARK);
        let have = self.written_trait_args(t, &tr);
        have.into_iter().filter_map(|h| h.first().copied()).find(|x| matches!(x, Type::Slice(_)) && !self.with_extras(&[*x]))
    }

    fn written_trait_args(&mut self, t: Type, tr: &str) -> Vec<Vec<Type>> {
        if let Type::Param(p) = t {
            if let Some(level) = crate::types::fn_trait(tr) {
                return self.callable(t).filter(|(k, _)| *k <= level).map(|(_, sig)| vec![sig]).into_iter().collect();
            }
            return self.bound_args.get(&(p, tr.to_string())).cloned().into_iter().collect();
        }
        if crate::types::fn_trait(tr).is_some() {
            return crate::types::callable(t).map(|(_, sig)| vec![sig]).into_iter().collect();
        }
        let mut out = crate::types::builtin_op_trait_args(t, tr);
        // `impl<T> Borrow<T> for T`: the arguments with `T` = this type.
        if crate::types::blanket_applies(t, tr) {
            let impls: Vec<_> = self.impl_trait_args.iter().filter(|e| e.0 == tr && e.1 == crate::types::BLANKET_KEY).cloned().collect();
            for (_, _, ps, args) in impls {
                let env = Self::args_env(&ps, &[GArg::Type(t)]);
                out.push(args.iter().map(|a| self.subst_type(*a, &env)).collect());
            }
        }
        for (key, gargs) in crate::types::keys_and_args(t) {
            let impls: Vec<_> = self.impl_trait_args.iter().filter(|e| e.0 == tr && e.1 == key).cloned().collect();
            for (_, _, ps, args) in impls {
                let env = Self::args_env(&ps, &gargs);
                out.push(args.iter().map(|a| self.subst_type(*a, &env)).collect());
            }
        }
        out
    }

    /// The methods of type `t` named `name` in its impls of generic traits
    /// (`scale[f64]`, `scale[V]` for `scale`); empty when it has `name` itself.
    pub(super) fn method_variants(&self, t: Type, name: &str) -> Vec<String> {
        let keys = crate::types::keys_and_args(t);
        let plain = self.method_key(t, name);
        // A method of `impl Equatable` stands next to those of `impl Equatable<U>`.
        if plain.is_some_and(|k| !self.default_traits_with(name).into_iter().any(|tr| self.trait_impls.contains_key(&(k, tr)))) {
            return Vec::new();
        }
        let prefix = format!("{name}[");
        let mut v: Vec<String> = self.methods.keys().filter(|(k, n)| n.starts_with(&prefix) && keys.iter().any(|x| x.0 == *k)).map(|(_, n)| n.clone()).collect();
        v.sort();
        v.dedup();
        if plain.is_some() {
            if !v.is_empty() {
                v.insert(0, name.to_string());
            }
            return v;
        }
        // And those of blanket impls (`impl<T> Borrow<T> for T`) that fit this type.
        v.extend(self.blanket_names(t, name));
        v
    }

    /// A method `name[...]` of the type's impls of generic traits, blanket impls left out.
    pub(super) fn own_variant(&self, t: Type, name: &str) -> Option<String> {
        self.method_variants(t, name).into_iter().find(|v| self.method_at(t, v).is_some())
    }

    /// The methods named `name` (or `name[...]`) of blanket impls that give `t` their trait.
    pub(super) fn blanket_names(&self, t: Type, name: &str) -> Vec<String> {
        if matches!(t, Type::Unknown) {
            return Vec::new();
        }
        let prefix = format!("{name}[");
        let mut v: Vec<String> = self
            .blanket_methods
            .iter()
            .filter(|(n, (tr, _))| (*n == name || n.starts_with(&prefix)) && crate::types::blanket_applies(t, tr))
            .map(|(n, _)| n.clone())
            .collect();
        v.sort();
        v
    }

    /// `v.scale(2.0)` on a type with several impls of a generic trait: the
    /// name of the method whose parameters fit the arguments (`scale[f64]`),
    /// recorded so that the program calls it. `None`: no such methods.
    pub(super) fn pick_variant(&mut self, t: Type, method: &Spanned<String>, args: &[Spanned<Expr>]) -> Option<String> {
        let chosen = self.choose_variant(t, method, args)?;
        if self.op_sugar {
            self.op_uses.insert((method.1.start, method.1.end), super::op_traits::OpUse::Rename(chosen.clone()));
        }
        Some(chosen)
    }

    /// Like `pick_variant`, without recording the choice (operators record their own use).
    pub(super) fn choose_variant(&mut self, t: Type, method: &Spanned<String>, args: &[Spanned<Expr>]) -> Option<String> {
        let variants = self.method_variants(t, &method.0);
        if variants.is_empty() {
            return None;
        }
        let chosen = if variants.len() == 1 {
            variants[0].clone()
        } else {
            let arg_types: Vec<Type> = args.iter().map(|a| self.peek_type(&strip_marker(a)).base).collect();
            let quiet = std::mem::replace(&mut self.peek_quiet, true);
            let mut fits = Vec::new();
            for v in &variants {
                let Some(sig) = self.type_method(t, &(v.clone(), method.1.clone()), &method.1) else { continue };
                // (`I` of `extend<I>`: any type that has the traits)
                let own: Vec<GP> = self.method_key(t, v).and_then(|k| self.method_generics.get(&(k, v.clone()))).map(|g| g.0.iter().map(|p| p.1).collect()).unwrap_or_default();
                let own = |x: Type| matches!(x, Type::Param(q) if own.iter().any(|g| matches!(g, GP::Type(p) if *p == q)));
                let ok = sig.params.len() == args.len()
                    && sig.params.iter().zip(&arg_types).zip(args).all(|((p, a), e)| {
                        p.base == *a || *a == Type::Unknown || own(p.base) || self.fit_args(&[p.base], &[*a]).is_some() || (p.base.is_int() && matches!(e.0, Expr::Int(_))) || (p.base.is_float() && matches!(e.0, Expr::Float(_) | Expr::Int(_)))
                            // `s.get(1..3)`: a literal of the same generic struct, its numbers take the type
                            || (matches!(e.0, Expr::StructLit { .. }) && same_template(p.base, *a))
                    });
                // `extend<I>` of `Extend<char>` and `Extend<String>`: the one whose bounds fit.
                let ok = ok
                    && sig.params.iter().zip(&arg_types).all(|(p, a)| match p.base {
                        Type::Param(q) if *a != Type::Unknown && own(p.base) => {
                            let env = match self.method_at(t, v) {
                                Some((k, targs)) => {
                                    let info = self.method_impl.get(&(k, v.clone())).and_then(|&i| self.impl_infos.get(i).cloned().flatten());
                                    info.map(|i| Self::env_of(&i.params, &targs)).unwrap_or_default()
                                }
                                None => Env::default(),
                            };
                            param_bounds(q).iter().all(|b| implements(*a, b)) && self.wrong_assoc(q, *a, &env).is_none()
                        }
                        _ => true,
                    });
                if ok {
                    fits.push(v.clone());
                }
            }
            self.peek_quiet = quiet;
            // An exact type wins over a literal that fits several.
            if fits.len() > 1 {
                let exact: Vec<String> = fits
                    .iter()
                    .filter(|v| {
                        self.method_at(t, v).and_then(|(k, _)| self.methods.get(&(k, (*v).clone()))).is_some_and(|s| s.params.iter().zip(&arg_types).all(|(p, a)| p.base == *a))
                    })
                    .cloned()
                    .collect();
                if exact.len() == 1 {
                    fits = exact;
                }
            }
            match fits.len() {
                1 => fits.pop().unwrap(),
                n => {
                    let shown: Vec<String> = variants.iter().map(|v| format!("`{v}`")).collect();
                    let what = if n == 0 { "none of them fits these arguments" } else { "more than one fits these arguments" };
                    self.err(&method.1, format!("`{t}` has `{}` from several impls ({}), and {what}", method.0, shown.join(", ")))
                        .help("the impl is chosen by the types of the arguments; give them the type of one impl's trait argument");
                    variants[0].clone()
                }
            }
        };
        Some(chosen)
    }

    /// Explains a missing method of a type parameter.
    pub(super) fn param_method_missing(&mut self, p: usize, method: &Spanned<String>) {
        let t = param_name(p);
        let bounds = param_bounds(p);
        let constant = crate::assoc_consts::is_const_name(&method.0);
        let has: Vec<String> = self
            .traits
            .iter()
            .filter(|(_, info)| info.methods.iter().any(|(n, _)| *n == method.0))
            .map(|(n, _)| format!("`{n}`"))
            .collect();
        let help = if !has.is_empty() {
            format!("`{}` comes from {}: add `where {t} : {}`", method.0, has.join(", "), has[0].trim_matches('`'))
        } else if bounds.is_empty() {
            format!("`{t}` can be any type, so it has only `copy()`; require a trait with `where {t} : ...`")
        } else {
            format!("the methods of `{t}` come from its traits: {}", bounds.join(", "))
        };
        self.err(&method.1, format!("`{t}` has no {} `{}`", if constant { "constant" } else { "method" }, method.0)).help(help);
    }

    /// The values of the constant parameters of a call, for the interpreter.
    pub(super) fn const_args(&mut self, params: &[(String, GP)], env: &Env) -> Vec<(String, ConstArg)> {
        let mut out: Vec<(String, ConstArg)> = Vec::new();
        for (n, gp) in params {
            if let GP::Type(p) = gp {
                // `sizeOf<T>` needs what a value of `T` is made of.
                if let Some(t) = env.types.get(p).copied().filter(|t| self.asks_sizes && *t != Type::Unknown) {
                    let arg = self.rt_size_arg(t);
                    out.push((size_param(n), arg));
                }
                // `T::make()` needs the type at run time too.
                let statics = param_bounds(*p).iter().any(|b| self.traits.get(b).is_some_and(|t| t.methods.iter().any(|(_, s)| s.receiver.is_none())));
                // An argument of a generic trait in a bound (`Q` of `K : Borrow<Q>`) picks the impl's method.
                let in_bound = self.hint_params.contains(p);
                // `alloc<T>` counts the bytes of `T`.
                let sizes = crate::modules::HEAP_SIZES.load(std::sync::atomic::Ordering::Relaxed);
                if statics || (sizes || !self.asks_traits.is_empty()) && !in_bound {
                    // `T::default()` with `T = List<i32>`: the whole type, with its arguments.
                    if let Some(t) = env.types.get(p).copied() {
                        if t != Type::Unknown {
                            if let (true, Some((size, _))) = (sizes, crate::types::size_and_align(t)) {
                                let name = self.rt_full_name(t);
                                self.rt_sizes.insert(name, size);
                            }
                            out.push((n.clone(), self.rt_type_arg(t)));
                        }
                    }
                } else if param_bounds(*p).iter().any(|b| b == "std::core::Enum") || in_bound {
                    // (`Q` = `G<bool>` with its arguments: `mix[G<T>]` and `mix[H<T>]` may be both there)
                    let whole = |t: Type| in_bound && matches!(t, Type::Struct(_) | Type::Enum(_)) && crate::types::key_and_args(t).is_some_and(|k| !k.1.is_empty());
                    if let Some(a) = env.types.get(p).copied().and_then(|t| if whole(t) { Some(self.rt_type_arg(t)) } else { self.rt_enum_arg(t) }) {
                        out.push((n.clone(), a));
                    }
                } else if self.may_be_tuple(*p) {
                    // `x.describe()` with `T` = `(List<i32>, u8)`: the values do not know all of the type.
                    match env.types.get(p).copied() {
                        Some(t @ (Type::Param(_) | Type::Tuple(_) | Type::Result(_))) => out.push((n.clone(), self.rt_type_arg(t))),
                        _ => {}
                    }
                }
            }
        }
        out.extend(self.assoc_args(params, env));
        out.extend(Self::number_args(params, env));
        out
    }

    /// `S::Error` in code generic over `S`: known at run time too when its traits have
    /// functions without `this` (`S::Error::custom("...")`).
    fn assoc_args(&mut self, params: &[(String, GP)], env: &Env) -> Vec<(String, ConstArg)> {
        let mut out = Vec::new();
        for (n, gp) in params {
            let GP::Type(p) = gp else { continue };
            let Some(t) = env.types.get(p).copied().filter(|t| *t != Type::Unknown) else { continue };
            for tr in param_bounds(*p) {
                for a in self.traits.get(&tr).map(|t| t.assoc.clone()).unwrap_or_default() {
                    let Type::Param(q) = self.projected(*p, &tr, &a) else { continue };
                    let statics = param_bounds(q).iter().any(|b| self.traits.get(b).is_some_and(|t| t.methods.iter().any(|(_, s)| s.receiver.is_none())));
                    if let Some(t) = self.asks_sizes.then(|| self.assoc_type_for(t, &tr, &a, None)).flatten() {
                        out.push((size_param(&format!("{n}::{a}")), self.rt_size_arg(t)));
                    }
                    if let Some(t) = statics.then(|| self.assoc_type_for(t, &tr, &a, None)).flatten() {
                        out.push((format!("{n}::{a}"), self.rt_type_arg(t)));
                    }
                }
            }
        }
        out
    }

    /// The run-time value of a type argument: the number of its whole name.
    pub(super) fn rt_type_arg(&mut self, t: Type) -> ConstArg {
        if let Type::Param(q) = t {
            return ConstArg::Param(param_name(q));
        }
        let (mut types, mut lens) = (Vec::new(), Vec::new());
        crate::types::params_in(t, &mut types, &mut lens);
        let name = self.rt_full_name(t);
        if types.is_empty() && lens.is_empty() {
            return ConstArg::Value(self.rt_id(name) as i128);
        }
        ConstArg::Type(name, types, lens)
    }

    /// The run-time value of a type argument for `sizeOf`, see `size_name`.
    fn rt_size_arg(&mut self, t: Type) -> ConstArg {
        if let Type::Param(q) = t {
            return ConstArg::Param(size_param(&param_name(q)));
        }
        let (mut types, mut lens) = (Vec::new(), Vec::new());
        let name = self.size_name(t, &mut types, &mut lens);
        if types.is_empty() && lens.is_empty() {
            return ConstArg::Value(self.rt_id(name) as i128);
        }
        ConstArg::Type(name, types, lens)
    }

    /// The name of a type as `native::TypeSizes` reads it: like `rt_full_name`, but it
    /// tells how a value is stored. A borrow kept in a value is an address, a closure
    /// is the tuple of what it keeps, and what an address points to makes no difference.
    fn size_name(&mut self, t: Type, types: &mut Vec<String>, lens: &mut Vec<String>) -> String {
        const ADDRESS: &str = "*const void";
        const SLICE: &str = "void[]";
        let of_ref = |t: Type| if matches!(t, Type::Slice(_)) { SLICE } else { ADDRESS }.to_string();
        let mut args_text = |c: &mut Self, args: Vec<GArg>| -> String {
            let args: Vec<String> = args
                .into_iter()
                .map(|a| match a {
                    GArg::Type(x) => c.size_name(x, types, lens),
                    GArg::Len(n) => {
                        lens.extend(crate::types::len_param(n).map(|p| const_param(p).0));
                        a.to_string()
                    }
                })
                .collect();
            args.join(",")
        };
        match t {
            Type::Param(q) => {
                let n = size_param(&param_name(q));
                types.push(n.clone());
                n
            }
            Type::Ptr(_) | Type::Func(_) => ADDRESS.to_string(),
            Type::Slice(_) => SLICE.to_string(),
            Type::Ref(id) => of_ref(crate::types::ref_info(id).0),
            Type::Borrow(id) => match crate::types::borrow_info(id).0 {
                // (a borrowed text is a text)
                Type::Str => "string".to_string(),
                t => of_ref(t),
            },
            Type::Struct(sid) => {
                let base = self.base_struct_name(sid);
                match instance_of(sid) {
                    Some((_, args)) => format!("{base}<{}>", args_text(self, args)),
                    None => base,
                }
            }
            Type::Enum(eid) => match crate::types::enum_instance_of(eid) {
                Some((template, args)) => {
                    let base = self.enums.get(&template).map(|e| e.name.clone()).unwrap_or_default();
                    format!("{base}<{}>", args_text(self, args))
                }
                None => self.enums.get(&eid).map(|e| e.name.clone()).unwrap_or_default(),
            },
            Type::Array(id) => {
                let (e, n) = crate::types::array_info(id);
                let len = args_text(self, vec![GArg::Len(n)]);
                // (without the brackets, `*const void[3]` is a pointer to an array)
                format!("({})[{len}]", self.size_name(e, types, lens))
            }
            Type::Tuple(id) => format!("({},)", args_text(self, tuple_elems(id).into_iter().map(GArg::Type).collect())),
            Type::Result(id) => {
                let (ok, err) = crate::types::result_types(id);
                format!("Result<{}>", args_text(self, vec![GArg::Type(ok), GArg::Type(err)]))
            }
            Type::Closure(id) => {
                let kept = crate::types::closure(id).captures;
                let kept: Vec<String> = kept.into_iter().map(|c| if c.mode != crate::types::Capture::Value || c.ty.is_ref() { of_ref(c.ty.base) } else { self.size_name(c.ty.base, types, lens) }).collect();
                format!("({},)", kept.join(","))
            }
            t => t.to_string(),
        }
    }

    /// Whether a type parameter has a trait that some tuple type has an impl of.
    pub(super) fn may_be_tuple(&self, p: usize) -> bool {
        !self.tuple_impls.is_empty() && param_bounds(p).iter().any(|b| self.tuple_impls.iter().any(|i| i.0 == *b))
    }

    pub(super) fn rt_id(&mut self, name: String) -> usize {
        match self.rt_enums.iter().position(|n| *n == name) {
            Some(i) => i,
            None => {
                self.rt_enums.push(name);
                self.rt_enums.len() - 1
            }
        }
    }

    /// The name of a type at run time with its type arguments (`std::heap::List<i32>`,
    /// `u8[3]`); the names of the arguments are known at run time too.
    pub(super) fn rt_full_name(&mut self, t: Type) -> String {
        let args_text = |c: &mut Self, args: Vec<GArg>| -> String {
            args.into_iter()
                .map(|a| match a {
                    GArg::Type(x) => {
                        let n = c.rt_full_name(x);
                        c.rt_id(n.clone());
                        n
                    }
                    len => len.to_string(),
                })
                .collect::<Vec<_>>()
                .join(",")
        };
        match t {
            Type::Struct(sid) => {
                let base = self.base_struct_name(sid);
                match instance_of(sid) {
                    Some((_, args)) => format!("{base}<{}>", args_text(self, args)),
                    None => base,
                }
            }
            Type::Enum(eid) => match crate::types::enum_instance_of(eid) {
                Some((template, args)) => {
                    let base = self.enums.get(&template).map(|e| e.name.clone()).unwrap_or_default();
                    format!("{base}<{}>", args_text(self, args))
                }
                None => self.enums.get(&eid).map(|e| e.name.clone()).unwrap_or_default(),
            },
            Type::Array(id) => {
                let (e, n) = crate::types::array_info(id);
                let en = self.rt_full_name(e);
                self.rt_id(en.clone());
                format!("{en}[{}]", GArg::Len(n))
            }
            Type::Tuple(id) => {
                let parts: Vec<String> = tuple_elems(id).into_iter().map(|e| self.rt_full_name(e)).collect();
                format!("({})", parts.join(", "))
            }
            Type::Result(id) => {
                let (ok, err) = crate::types::result_types(id);
                format!("Result<{}, {}>", self.rt_full_name(ok), self.rt_full_name(err))
            }
            t => t.to_string(),
        }
    }

    /// The run-time value of a type argument of an `Enum` parameter: the
    /// number of the enum, or the parameter of the calling code with that name.
    pub(super) fn rt_enum_arg(&mut self, t: Type) -> Option<ConstArg> {
        match t {
            Type::Enum(eid) => {
                let name = self.enums.get(&eid)?.name.clone();
                let id = match self.rt_enums.iter().position(|n| *n == name) {
                    Some(i) => i,
                    None => {
                        self.rt_enums.push(name);
                        self.rt_enums.len() - 1
                    }
                };
                Some(ConstArg::Value(id as i128))
            }
            Type::Param(p) => Some(ConstArg::Param(param_name(p))),
            Type::Struct(sid) => {
                let name = self.base_struct_name(sid);
                let id = match self.rt_enums.iter().position(|n| *n == name) {
                    Some(i) => i,
                    None => {
                        self.rt_enums.push(name);
                        self.rt_enums.len() - 1
                    }
                };
                Some(ConstArg::Value(id as i128))
            }
            Type::Unknown => None,
            // Other types by their name (`i32`, `string`): for picking a method of a generic trait.
            t => {
                // `T[N]::default()` needs the type of the elements too.
                if let Type::Array(id) = t {
                    self.rt_enum_arg(crate::types::array_info(id).0);
                }
                let name = t.to_string();
                let id = match self.rt_enums.iter().position(|n| *n == name) {
                    Some(i) => i,
                    None => {
                        self.rt_enums.push(name);
                        self.rt_enums.len() - 1
                    }
                };
                Some(ConstArg::Value(id as i128))
            }
        }
    }

    fn number_args(params: &[(String, GP)], env: &Env) -> Vec<(String, ConstArg)> {
        params
            .iter()
            .filter_map(|(n, gp)| match gp {
                GP::Const(c) => {
                    let len = *env.lens.get(c)?;
                    Some((
                        n.clone(),
                        match len_param(len) {
                            Some(c2) => ConstArg::Param(const_param(c2).0),
                            None => ConstArg::Value(len as i128),
                        },
                    ))
                }
                GP::Type(_) => None,
            })
            .collect()
    }

    /// A call of a generic function: finds the arguments for its parameters
    /// (written `max<i32>(...)`, or from the values and the expected result),
    /// checks their traits and then checks the call like any other.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn generic_call(
        &mut self,
        g: &GenericFn,
        explicit: Option<&[Spanned<TypeExpr>]>,
        args: &[Spanned<Expr>],
        span: &Span,
        expected: Option<Ty>,
        what: String,
        key: String,
    ) -> (Ty, Vec<Origin>) {
        if let Some(&pi) = self.fn_packs.get(&key) {
            return self.variadic_call(g, pi, explicit, args, span, expected, what, key);
        }
        let env = match explicit {
            Some(targs) => match self.resolve_gargs(&g.params, targs, span, &what, false) {
                Some(gargs) => Self::env_of(&g.params, &gargs),
                None => {
                    self.check_args_read(args);
                    return unknown();
                }
            },
            None => match self.infer_generic_env(&g.params, &g.sig, g.ret, args, span, expected, &what, &key) {
                Some(env) => env,
                None => {
                    self.check_args_read(args);
                    return unknown();
                }
            },
        };
        let params: Vec<Ty> = g.sig.iter().map(|p| self.subst_ty(*p, &env)).collect();
        let ret = self.subst_ty(g.ret, &env);
        if matches!(g.ret.base, Type::Ref(_)) && ret.is_ref() {
            self.ref_rets.insert((span.start, span.end));
        }
        if g.ret.is_ref() && !ret.is_ref() {
            self.value_results.insert((span.start, span.end));
        }
        if !super::shows_borrow(g.ret.base) && carries_borrow(ret.base) {
            self.content_results.insert((span.start, span.end));
        }
        self.note_generic_call(&g.params, &env, span);
        self.note_static_args(&g.params, &g.sig, span, &what);
        self.note_unheld(&g.params, &g.sig, g.ret.base, &env, span);
        if params.iter().any(|p| p.is_unknown()) || ret.is_unknown() {
            self.check_args_read(args);
            return unknown();
        }
        let ft = Ty::value(intern_fn(params, ret));
        self.const_call(Some(&key), span, &what);
        self.set_call_effects(Some(key));
        self.call_with(ft, args, span, what, Vec::new())
    }

    /// `log("x =", x, 2.5)` of `void fn log<Args...>(Args... args)`: the
    /// values after the fixed parameters go to the pack, each with its own
    /// type, which must have the traits of the pack's `where`. `inner(args...)`
    /// gives on the values of a pack of the function being checked.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn variadic_sig(
        &mut self,
        g: &GenericFn,
        pi: usize,
        explicit: Option<&[Spanned<TypeExpr>]>,
        args: &[Spanned<Expr>],
        span: &Span,
        expected: Option<Ty>,
        what: &str,
        key: &str,
    ) -> Option<(Vec<Ty>, Ty, Vec<Spanned<Expr>>)> {
        let what = what.to_string();
        let key = key.to_string();
        let Type::Param(pp) = g.sig[pi].base else {
            self.check_args_read(args);
            return None;
        };
        let pack_name = g.params.iter().find(|(_, gp)| *gp == GP::Type(pp)).map(|p| p.0.clone()).unwrap_or_default();
        let fixed: Vec<(String, GP)> = g.params.iter().filter(|(_, gp)| *gp != GP::Type(pp)).cloned().collect();
        let is_spread = |a: &Spanned<Expr>| matches!(&a.0, Expr::Spread(_)) || matches!(&a.0, Expr::MutOf(i) if matches!(i.0, Expr::Spread(_)));
        let spreads: Vec<&Spanned<Expr>> = args.iter().filter(|a| is_spread(a)).collect();
        let plain_args: Vec<Spanned<Expr>> = args.iter().filter(|a| !is_spread(a)).cloned().collect();
        if args.len() < pi || args[..pi].iter().any(is_spread) {
            let e = self.err(span, format!("{what} needs at least {pi} argument(s) before the values of `{pack_name}...`"));
            if args.len() < pi {
                e.label(format!("{} given", args.len()));
            }
            self.check_args_read(&plain_args);
            return None;
        }
        if let Some(t) = explicit {
            if let Some(a) = t.first() {
                self.err(&a.1, format!("the types of a variadic function are found from the values; write {what} without `<...>`"));
            }
            self.check_args_read(&plain_args);
            return None;
        }
        let rest = &args[pi..];
        if !spreads.is_empty() && rest.len() != 1 {
            self.err(&spreads[0].1, "`args...` gives on all values of a pack, so it must be the only value after the fixed arguments");
            self.check_args_read(&plain_args);
            return None;
        }
        let Some(env) = (if fixed.is_empty() && pi == 0 {
            Some(Env::default())
        } else {
            self.infer_generic_env(&fixed, &g.sig[..pi], g.ret, &args[..pi], span, expected, &what, &key)
        }) else {
            self.check_args_read(&plain_args);
            return None;
        };
        let mut params: Vec<Ty> = g.sig[..pi].iter().map(|p| self.subst_ty(*p, &env)).collect();
        let bounds_of = [(pack_name.clone(), GP::Type(pp))];
        let spread_name = spreads.first().map(|a| match &a.0 {
            Expr::MutOf(i) => match &i.0 {
                Expr::Spread(n) => (n.clone(), true),
                _ => (String::new(), true),
            },
            Expr::Spread(n) => (n.clone(), false),
            _ => (String::new(), false),
        });
        if let Some((n, marked)) = spread_name {
            let n = &n;
            let at = &spreads[0].1;
            let src = self.lookup(n).filter(|id| self.pack_vars.contains(id));
            let Some(src) = src else {
                self.err(at, format!("`{n}` is not a pack; `...` gives on the values of a parameter `Args... {n}`"));
                self.check_args_read(&plain_args);
                return None;
            };
            let smode = self.vars[src].param.unwrap_or(Mode::Read);
            let want = g.sig[pi];
            if want.reference == RefKind::Mut && smode != Mode::Mut {
                self.err(at, format!("{what} changes its values, but `{n}` only reads them"))
                    .help(format!("declare the parameter `mut ... {n}`"));
            } else if want.reference == RefKind::Mut && !marked {
                self.err(at, format!("{what} changes its values, so they are lent with `mut`"))
                    .help(format!("write `mut {n}...`"));
            } else if want.reference != RefKind::Mut && marked {
                self.err(at, format!("{what} only reads its values; remove `mut`"))
                    .help(format!("write `{n}...`"));
            }
            let st = self.vars[src].ty.base;
            let mut e = env.clone();
            e.types.insert(pp, st);
            if !self.check_bounds(&bounds_of, &e, at, &what) {
                self.check_args_read(&plain_args);
                return None;
            }
            let ret = self.subst_ty(g.ret, &env);
            if params.iter().any(|p| p.is_unknown()) || ret.is_unknown() {
                self.check_args_read(&plain_args);
                return None;
            }
            self.note_generic_call(&fixed, &env, span);
            return Some((params, ret, plain_args));
        }
        let mut rt_args = Vec::new();
        for (i, a) in rest.iter().enumerate() {
            let t = self.peek_type(&strip_marker(a));
            self.pack_types.insert((a.1.start, a.1.end), t.base);
            let known = self.known_type(t.base);
            self.arg_traits.insert((a.1.start, a.1.end), known);
            if t.is_unknown() {
                self.check_args_read(&plain_args);
                return None;
            }
            let mut e = env.clone();
            e.types.insert(pp, t.base);
            if !self.check_bounds(&bounds_of, &e, &a.1, &what) {
                self.check_args_read(&plain_args);
                return None;
            }
            params.push(self.subst_ty(g.sig[pi], &e));
            // `Args::default()` in the body: the type of each value at run time (`Args#0`, ...).
            rt_args.extend(self.const_args(&[(format!("{pack_name}#{i}"), GP::Type(pp))], &e));
        }
        let ret = self.subst_ty(g.ret, &env);
        if params.iter().any(|p| p.is_unknown()) || ret.is_unknown() {
            self.check_args_read(&plain_args);
            return None;
        }
        self.note_generic_call(&fixed, &env, span);
        if !rt_args.is_empty() {
            self.generic_args.entry((span.start, span.end)).or_default().extend(rt_args);
        }
        Some((params, ret, args.to_vec()))
    }

    /// `log("x =", x, 2.5)`: a call of a variadic function (see `variadic_sig`).
    #[allow(clippy::too_many_arguments)]
    fn variadic_call(
        &mut self,
        g: &GenericFn,
        pi: usize,
        explicit: Option<&[Spanned<TypeExpr>]>,
        args: &[Spanned<Expr>],
        span: &Span,
        expected: Option<Ty>,
        what: String,
        key: String,
    ) -> (Ty, Vec<Origin>) {
        let Some((params, ret, call_args)) = self.variadic_sig(g, pi, explicit, args, span, expected, &what, &key) else {
            return unknown();
        };
        let ft = Ty::value(intern_fn(params, ret));
        self.const_call(Some(&key), span, &what);
        self.set_call_effects(Some(key));
        self.call_with(ft, &call_args, span, what, Vec::new())
    }

    /// `m.get(5)` / `m[5]` on a `HashMap<u64, ...>`: a number literal given to a
    /// type parameter `Q` of the method takes its type from the bound
    /// `K : Borrow<Q>` (the only number type `K` can be borrowed as), like
    /// Rust's inference; otherwise it stays as the literal decided.
    pub(super) fn refine_literal_args(&mut self, t: Type, name: &str, args: &[Spanned<Expr>], sig: &[Ty], env: &mut Env) {
        let Some((key, targs)) = self.method_at(t, name) else { return };
        let Some(outer) = self.method_outer.get(&(key, name.to_string())).cloned() else { return };
        let Some(&i) = self.method_impl.get(&(key, name.to_string())) else { return };
        let Some(Some(info)) = self.impl_infos.get(i).cloned() else { return };
        let ienv = Self::env_of(&info.params, &targs);
        for (a, p) in args.iter().zip(sig) {
            let Type::Param(q) = p.base else { continue };
            let a = strip_marker(a);
            let int = match &a.0 {
                Expr::Int(_) => true,
                Expr::Float(_) => false,
                Expr::Unary(UnOp::Neg, inner) => matches!(inner.0, Expr::Int(_)),
                _ => continue,
            };
            for (op, tr, bargs) in &outer {
                if bargs.as_slice() != [Type::Param(q)] {
                    continue;
                }
                let Some(&ot) = ienv.types.get(op) else { continue };
                let fit: Vec<Type> = self
                    .trait_args_of(ot, tr)
                    .into_iter()
                    .filter_map(|h| h.first().copied())
                    .filter(|x| if int { x.is_int() } else { x.is_float() })
                    .collect();
                if let [only] = fit.as_slice() {
                    env.types.insert(q, *only);
                }
            }
        }
    }

    /// `map.get("a")`: the method's `where K : Borrow<Q>` about a parameter of
    /// its `impl`, checked with `K` from the receiver and `Q` from the arguments.
    pub(super) fn check_outer_bounds(&mut self, t: Type, name: &str, env: &Env, span: &Span) {
        let Some((key, args)) = self.method_at(t, name) else { return };
        let Some(outer) = self.method_outer.get(&(key, name.to_string())).cloned() else { return };
        let Some(&i) = self.method_impl.get(&(key, name.to_string())) else { return };
        let Some(Some(info)) = self.impl_infos.get(i).cloned() else { return };
        let mut all = Self::env_of(&info.params, &args);
        for (p, x) in &env.types {
            all.types.insert(*p, *x);
        }
        for (p, tr, targs) in outer {
            let Some(&ty) = all.types.get(&p) else { continue };
            if matches!(ty, Type::Unknown | Type::Param(_)) {
                continue;
            }
            let want: Vec<Type> = targs.iter().map(|a| self.subst_type(*a, &all)).collect();
            let shown = |v: &[Type]| if v.is_empty() { String::new() } else { format!("<{}>", v.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(", ")) };
            let fits = implements(ty, &tr) && (want.is_empty() || {
                let have = self.trait_args_of(ty, &tr);
                have.is_empty() || have.iter().any(|h| self.fit_args(h, &want).is_some() || h.iter().chain(&want).any(|x| *x == Type::Unknown))
            });
            if !fits {
                let short = tr.rsplit("::").next().unwrap_or(&tr).to_string();
                let base = name.split('[').next().unwrap_or(name);
                let what = if base == "index" || base == "indexMut" { "`x[key]`".to_string() } else { format!("`{base}`") };
                self.err(span, format!("{what} needs `{ty} : {short}{}` here, but `{ty}` does not have it", shown(&want)))
                    .help(format!("give the argument a type that `{ty}` can be borrowed as (e.g. the key type itself)"));
            }
        }
    }

    fn known_type(&self, t: Type) -> KnownType {
        KnownType { name: t.to_string(), param: matches!(t, Type::Param(_)), traits: self.asks_traits.iter().filter(|tr| implements(t, tr)).cloned().collect() }
    }

    /// `if const (T : Debug)`: the type parameter and all its traits when it has these too.
    pub(super) fn asked_bounds(&mut self, w: &WhereClause) -> Option<(usize, Vec<String>)> {
        let (name, at) = &w.param;
        let Some(GScope::Type(Type::Param(p))) = self.find_gscope(name) else {
            let what = if name.contains("::") { "an associated type cannot be asked about (yet)".to_string() } else { format!("`{name}` is not a type parameter here") };
            self.err(at, what).help("`if const (T : Trait)` asks about a type parameter of the function or of its `impl`");
            return None;
        };
        let mut bounds = param_bounds(p);
        for (k, (tr, span)) in w.traits.iter().enumerate() {
            let short = tr.rsplit("::").next().unwrap_or(tr).to_string();
            if tr == STATIC || tr == SEND || tr == SYNC || crate::types::fn_trait(tr).is_some() || matches!(tr.as_str(), "std::core::Copy" | "std::core::Clone" | "std::core::Enum") {
                self.err(span, format!("`if const` cannot ask for `{short}` (yet)"))
                    .help("the compiler gives this one to types by itself; ask for a trait that types get with `impl`");
                return None;
            }
            let Some(info) = self.traits.get(tr) else {
                self.err(span, format!("cannot find trait `{tr}`"));
                return None;
            };
            if !info.params.is_empty() || !w.trait_args[k].is_empty() || !w.assoc[k].is_empty() || !info.assoc.is_empty() {
                self.err(span, format!("`if const` cannot ask for `{short}` (yet): it has type arguments or associated types"));
                return None;
            }
            for s in self.with_supers(tr) {
                if !bounds.contains(&s) {
                    bounds.push(s);
                }
            }
        }
        Some((p, bounds))
    }

    /// The values of constant (and `Enum`) parameters of a generic call, kept for the interpreter.
    pub(super) fn note_generic_call(&mut self, params: &[(String, GP)], env: &Env, span: &Span) {
        let types = params
            .iter()
            .filter_map(|(n, gp)| match gp {
                GP::Type(p) => Some((n.clone(), crate::types::type_expr_in_generics(*env.types.get(p)?, span)?.0)),
                GP::Const(c) => Some((n.clone(), crate::types::len_expr(*env.lens.get(c)?))),
            })
            .collect();
        self.call_types.insert((span.start, span.end), types);
        let known = params.iter().filter_map(|(n, gp)| match gp {
            GP::Type(p) => Some((n.clone(), self.known_type(*env.types.get(p)?))),
            GP::Const(_) => None,
        });
        let known: Vec<_> = known.collect();
        self.call_traits.insert((span.start, span.end), known);
        let consts = self.const_args(params, env);
        if !consts.is_empty() {
            self.generic_args.insert((span.start, span.end), consts);
        }
    }

    /// The arguments of the type parameters of a call, found from the values
    /// (and the expected result) and checked against their traits; `None` after an error.
    #[allow(clippy::too_many_arguments)]
    /// A lambda with an error in it: it has no type.
    fn broken_lambda(&mut self, e: &Spanned<Expr>) -> bool {
        let e = strip_marker(e);
        matches!(e.0, Expr::Lambda(_)) && self.peek_type(&e).is_unknown()
    }

    pub(super) fn infer_generic_env(
        &mut self,
        gparams: &[(String, GP)],
        sig: &[Ty],
        gret: Ty,
        args: &[Spanned<Expr>],
        span: &Span,
        expected: Option<Ty>,
        what: &str,
        key: &str,
    ) -> Option<Env> {
        let g = GenericFn { params: gparams.to_vec(), scope: HashMap::default(), sig: sig.to_vec(), ret: gret };
        let what = what.to_string();
        let vars: Vec<GP> = g.params.iter().map(|p| p.1).collect();
        // The type parameters of the `impl` in a call of a method.
        let outer = self.outer_env.take().unwrap_or_default();
        // The type arguments written in the call.
        let given = self.given_env.take().unwrap_or_default();
                let mut env = given.clone();
                let complete = |env: &Env| vars.iter().all(|v| match v {
                    GP::Type(p) => env.types.contains_key(p),
                    GP::Const(c) => env.lens.contains_key(c),
                });
                // Values that are not bare literals decide first: `max(x, 1)` with a `u8` x.
                for literal_pass in [false, true] {
                    for (a, p) in args.iter().zip(&g.sig) {
                        if complete(&env) {
                            break;
                        }
                        if is_untyped_literal(&a.0) != literal_pass {
                            continue;
                        }
                        if self.needs_context(&a.0) {
                            continue;
                        }
                        self.want_ptr = p.base.ptr().is_some() && matches!(a.0, Expr::AddrOf { .. });
                        let t = self.peek_type(&strip_marker(a));
                        self.want_ptr = false;
                        if !t.is_unknown() {
                            self.unify(p.base, t.base, &mut env, &vars);
                        }
                    }
                    self.bind_fn_bounds(&g.params, &mut env, &vars, &outer);
                    if !literal_pass {
                        if let Some(e) = expected {
                            let e = self.tried(g.ret.base, e.base);
                            self.unify(g.ret.base, e, &mut env, &vars);
                        }
                    }
                }
                self.args_from_bounds(args, &g.sig, &mut env, &given, span, &g.params);
                let missing: Vec<&str> = g
                    .params
                    .iter()
                    .filter(|(_, gp)| match gp {
                        GP::Type(p) => !env.types.contains_key(p),
                        GP::Const(c) => !env.lens.contains_key(c),
                    })
                    .map(|p| p.0.as_str())
                    .collect();
                if !missing.is_empty() {
                    if args.iter().any(|a| self.broken_lambda(a)) {
                        // The errors in it are reported when the arguments are checked.
                        return None;
                    }
                    let names: Vec<String> = g.params.iter().map(|(n, _)| n.clone()).collect();
                    self.err(span, format!("cannot tell what `{}` is in this call of {what}", missing.join("`, `")))
                        .help(format!("write the types after the name, e.g. `{}<{}>(...)`", crate::ast::base_method_name(key.split("::").last().unwrap_or(&key)), names.join(", ")));
                    return None;
                }
                // (a type written in the call stays)
                let open: Vec<Ty> = g.sig.iter().map(|p| if matches!(p.base, Type::Param(q) if given.types.contains_key(&q)) { Ty::unknown() } else { *p }).collect();
                self.literals_in_tuples(args, &open, &mut env);
                self.literals_in_structs(args, &open, &mut env, &outer);
                self.outer_env = Some(outer);
                if !self.check_bounds(&g.params, &env, span, &what) {
                    return None;
                }
        Some(env)
    }

    /// `assertEq(s.len(), 3)` with `where T : Equatable<U>`: a value whose own type does
    /// not fit the bound (`3` is an `i32`), or which has none by itself (`None`), takes the
    /// type `T` has the trait for, when the value can be given as it. `T` itself goes
    /// first, otherwise it must be the only one.
    fn args_from_bounds(&mut self, args: &[Spanned<Expr>], sig: &[Ty], env: &mut Env, given: &Env, span: &Span, params: &[(String, GP)]) {
        let arg_of = |q: usize| args.iter().zip(sig).find(|(_, s)| s.base == Type::Param(q)).map(|(a, s)| (a, *s));
        for (_, gp) in params {
            let GP::Type(p) = *gp else { continue };
            for tr in param_bounds(p) {
                if crate::types::fn_trait(&tr).is_some() {
                    continue;
                }
                let Some([Type::Param(q)]) = self.bound_args.get(&(p, tr.clone())).map(|a| a.as_slice()) else { continue };
                let q = *q;
                if q == p || given.types.contains_key(&q) || !params.iter().any(|x| x.1 == GP::Type(q)) {
                    continue;
                }
                let Some((arg, want)) = arg_of(q) else { continue };
                let t = env.types.get(&p).copied();
                let have: Vec<Type> = t.into_iter().flat_map(|t| self.trait_args_of(t, &tr)).filter_map(|a| a.first().copied()).collect();
                let now = env.types.get(&q).copied();
                if t.is_some() && have.is_empty() || now.is_some_and(|u| have.contains(&u) || matches!(u, Type::Param(_) | Type::Unknown)) {
                    continue;
                }
                let mut fit: Vec<Type> = Vec::new();
                for h in have {
                    if !fit.contains(&h) && self.can_give(arg, Ty { base: h, ..want }) {
                        fit.push(h);
                    }
                }
                let found = if t.is_some_and(|t| fit.contains(&t)) { t } else if let [one] = fit[..] { Some(one) } else { None };
                if let Some(u) = found {
                    env.types.insert(q, u);
                    self.bound_types.insert((span.start, span.end));
                    continue;
                }
                // `assertEq(3, s.len())`: the first value is the one without a type of its own.
                let (Some(u), Some((first, want))) = (now, arg_of(p)) else { continue };
                if !given.types.contains_key(&p)
                    && (is_untyped_literal(&first.0) || self.needs_context(&first.0))
                    && self.trait_args_of(u, &tr).iter().any(|a| a.first() == Some(&u))
                    && self.can_give(first, Ty { base: u, ..want })
                {
                    env.types.insert(p, u);
                    self.bound_types.insert((span.start, span.end));
                }
            }
        }
    }

    /// Whether the value `e` can be given where a `want` is needed.
    fn can_give(&mut self, e: &Spanned<Expr>, want: Ty) -> bool {
        let quiet = std::mem::replace(&mut self.peek_quiet, true);
        let ok = !self.peek_type_for(e, Some(want), Ctx::Read).is_unknown();
        self.peek_quiet = quiet;
        ok
    }

    /// The type a call of a function that returns `ret` must give: `T x = try f();`
    /// expects `Result<T, ?>` of it, which is `Option<T>` when `f` returns an `Option`.
    fn tried(&mut self, ret: Type, expected: Type) -> Type {
        let (Some(_), Type::Result(id)) = (self.option_inner(ret), expected) else { return expected };
        let (value, _) = crate::types::result_types(id);
        let template = self.generic_enums["Option"].template;
        self.instantiate_enum(template, vec![GArg::Type(value)]).map_or(expected, Type::Enum)
    }

    /// The names of type parameters in the code they belong to.
    pub(super) fn params_scope(params: &[(String, GP)]) -> HashMap<String, GScope> {
        let of = |gp: &GP| match gp {
            GP::Type(p) => GScope::Type(Type::Param(*p)),
            GP::Const(c) => GScope::Const(*c),
        };
        params.iter().map(|(n, gp)| (n.clone(), of(gp))).collect()
    }

    /// `connect(("localhost", 80))` with `impl ... for (string, u16)`: number literals
    /// in a tuple take the types of the only impl that fits, like Rust's inference.
    /// When the type they have anyway (`i32`) has the trait, it stays.
    fn literals_in_tuples(&mut self, args: &[Spanned<Expr>], sig: &[Ty], env: &mut Env) {
        for (a, p) in args.iter().zip(sig) {
            let Type::Param(q) = p.base else { continue };
            let Some(&t) = env.types.get(&q) else { continue };
            let a = strip_marker(a);
            let bounds = param_bounds(q);
            if !matches!((&a.0, t), (Expr::Tuple(_), Type::Tuple(_))) || bounds.iter().all(|b| implements(t, b)) {
                continue;
            }
            let mut fit: Vec<Type> = Vec::new();
            for (tr, types, ..) in self.tuple_impls.clone() {
                if bounds.contains(&tr) {
                    let with = self.literals_as(&a, t, types[0]);
                    if !fit.contains(&with) && bounds.iter().all(|b| implements(with, b)) {
                        fit.push(with);
                    }
                }
            }
            if let [only] = fit.as_slice() {
                env.types.insert(q, *only);
                self.note_tuple_lits(&a, *only);
            }
        }
    }

    /// `list.drain(0..<2)` with `where R : RangeBounds<usize>`: the numbers written in
    /// a generic struct (a range) take the type the bound asks for, like Rust's inference.
    /// When the type they have anyway (`i32`) fits, it stays.
    fn literals_in_structs(&mut self, args: &[Spanned<Expr>], sig: &[Ty], env: &mut Env, outer: &Env) {
        for (a, p) in args.iter().zip(sig) {
            let Type::Param(q) = p.base else { continue };
            let Some(&t) = env.types.get(&q) else { continue };
            let a = strip_marker(a);
            let Expr::StructLit { fields, targs, .. } = &a.0 else { continue };
            let Some((template, targs_now)) = (match t { Type::Struct(id) => instance_of(id), _ => None }) else { continue };
            let [GArg::Type(have)] = targs_now.as_slice() else { continue };
            let open = |e: &Spanned<Expr>| match &e.0 {
                Expr::Int(_) => true,
                Expr::Unary(UnOp::Neg, i) => matches!(i.0, Expr::Int(_)),
                Expr::Var(n) => self.lookup(n).is_some_and(|id| self.vars[id].lit),
                _ => false,
            };
            if !targs.is_empty() || !have.is_int() || fields.is_empty() || !fields.iter().all(|f| open(&f.1)) {
                continue;
            }
            let mut all = outer.clone();
            all.types.extend(env.types.iter().map(|(k, v)| (*k, *v)));
            let bounds = param_bounds(q);
            let mut wants: Vec<Type> = bounds.iter().filter_map(|b| self.bound_args.get(&(q, b.clone()))).flatten().copied().collect();
            wants.extend(self.bound_assoc.iter().filter(|(k, _)| k.0 == q).map(|(_, w)| *w));
            for w in wants {
                let w = self.subst_type(w, &all);
                if !w.is_int() || w == *have {
                    continue;
                }
                let Some(id) = self.instantiate(template, vec![GArg::Type(w)]) else { continue };
                let with = Type::Struct(id);
                let fits = |c: &mut Self, t: Type| {
                    bounds.iter().all(|b| {
                        implements(t, b)
                            && c.bound_args.get(&(q, b.clone())).cloned().is_none_or(|want| {
                                let want: Vec<Type> = want.iter().map(|x| c.subst_type(*x, &all)).collect();
                                let have = c.trait_args_of(t, b);
                                have.iter().any(|h| c.fit_args(h, &want).is_some())
                            })
                    }) && c.wrong_assoc(q, t, &all).is_none()
                };
                if !fits(self, t) && fits(self, with) {
                    env.types.insert(q, with);
                    break;
                }
            }
        }
    }

    /// The type `t` of `e` with its number literals (also in inner tuples) of the types in `want`.
    fn literals_as(&self, e: &Spanned<Expr>, t: Type, want: Type) -> Type {
        match (&e.0, t, want) {
            (Expr::Tuple(items), Type::Tuple(have), Type::Tuple(want)) => {
                let (have, want) = (tuple_elems(have), tuple_elems(want));
                if items.len() != have.len() || have.len() != want.len() {
                    return t;
                }
                intern_tuple(items.iter().zip(have).zip(want).map(|((e, h), w)| self.literals_as(e, h, w)).collect())
            }
            (Expr::Int(_), ..) if want.is_numeric() => want,
            (Expr::Float(_), ..) if want.is_float() => want,
            (Expr::Unary(UnOp::Neg, inner), ..) if matches!(inner.0, Expr::Int(_) | Expr::Float(_)) => self.literals_as(inner, t, want),
            // `port := 80;`: a variable from a bare literal takes its type from its use.
            (Expr::Var(n), ..) if want.is_int() && self.lookup(n).is_some_and(|id| self.vars[id].lit && self.vars[id].ty.base.is_int()) => want,
            _ => t,
        }
    }

    fn note_tuple_lits(&mut self, e: &Spanned<Expr>, want: Type) {
        match (&e.0, want) {
            (Expr::Tuple(items), Type::Tuple(id)) => {
                for (e, w) in items.iter().zip(tuple_elems(id)) {
                    self.note_tuple_lits(e, w);
                }
            }
            (Expr::Var(_), _) => self.note_lit(e, want),
            _ => {}
        }
    }

    /// `Pair::make(1, 2)`, `List<u8, 16>::empty()` – a function without `this`
    /// of a generic struct.
    pub(super) fn generic_static_call(
        &mut self,
        ty: &Spanned<String>,
        targs: &[Spanned<TypeExpr>],
        name: &Spanned<String>,
        fn_targs: &[Spanned<TypeExpr>],
        args: &[Spanned<Expr>],
        span: &Span,
        expected: Option<Ty>,
    ) -> (Ty, Vec<Origin>) {
        let template = self.generic_structs[&ty.0].template;
        let key = (template, name.0.clone());
        let (Some(sig), Some(&i)) = (self.methods.get(&key).cloned(), self.method_impl.get(&key)) else {
            self.err(&name.1, format!("`{}` has no function `{}`", ty.0, name.0));
            self.check_args_read(args);
            return unknown();
        };
        if sig.receiver.is_some() {
            self.err(&name.1, format!("`{}` takes `this`; call it on a value", name.0))
                .help(format!("e.g. `value.{}(...)`", name.0));
            self.check_args_read(args);
            return unknown();
        }
        let Some(Some(info)) = self.impl_infos.get(i).cloned() else {
            self.check_args_read(args);
            return unknown();
        };
        let g = GenericFn { params: info.params.clone(), scope: info.scope.clone(), sig: sig.params, ret: sig.ret };
        let explicit = if targs.is_empty() { None } else { Some(targs) };
        self.static_call_of(template, g, explicit, ty, name, fn_targs, args, span, expected)
    }

    /// The call of a function `name` of the generic type `ty` (a struct or an
    /// enum, by its key in the methods); `g` has the parameters of the type.
    #[allow(clippy::too_many_arguments)]
    fn static_call_of(
        &mut self,
        owner: usize,
        g: GenericFn,
        explicit: Option<&[Spanned<TypeExpr>]>,
        ty: &Spanned<String>,
        name: &Spanned<String>,
        fn_targs: &[Spanned<TypeExpr>],
        args: &[Spanned<Expr>],
        span: &Span,
        expected: Option<Ty>,
    ) -> (Ty, Vec<Origin>) {
        let what = format!("`{}::{}`", ty.0, name.0);
        // `List<i32>::read(mut d)` of `own Self fn read<D>(mut D d)`: a function with
        // type parameters of its own, besides those of the type.
        let own_gp = self.method_generics.get(&(owner, name.0.clone())).cloned();
        let key = format!("{}::{}", ty.0, name.0);
        if let (None, Some(a)) = (&own_gp, fn_targs.first()) {
            self.no_targs(&a.1, &what, &name.0);
            self.check_args_read(args);
            return unknown();
        }
        if let (Some((gp, scope)), false) = (own_gp, self.fn_packs.contains_key(&key)) {
            if !self.give_targs(&gp, fn_targs, span, &what) {
                self.check_args_read(args);
                return unknown();
            }
            // (kept until the type arguments of the type itself are checked)
            let given = self.given_env.take();
            let Some(targs) = explicit else {
                let params = g.params.iter().cloned().chain(gp).collect();
                let g = GenericFn { params, scope, sig: g.sig, ret: g.ret };
                self.given_env = given;
                return self.generic_call(&g, None, args, span, expected, what, key);
            };
            let Some(gargs) = self.resolve_gargs(&g.params, targs, span, &what, false) else {
                self.check_args_read(args);
                return unknown();
            };
            let env = Self::env_of(&g.params, &gargs);
            let sig = g.sig.iter().map(|t| self.subst_ty(*t, &env)).collect();
            let ret = self.subst_ty(g.ret, &env);
            self.outer_env = Some(env.clone());
            self.given_env = given;
            let out = self.generic_call(&GenericFn { params: gp, scope, sig, ret }, None, args, span, expected, what, key);
            let outer = self.const_args(&g.params, &env);
            if !outer.is_empty() {
                self.generic_args.entry((span.start, span.end)).or_default().extend(outer);
            }
            return out;
        }
        // (a variadic function finds its types from the values)
        let explicit = if fn_targs.is_empty() { explicit } else { Some(fn_targs) };
        self.generic_call(&g, explicit, args, span, expected, what, key)
    }

    /// `Pair { first = 1, second = "a" }` / `Pair<i32, string> { ... }` – finds the struct type.
    pub(super) fn generic_struct_lit_type(
        &mut self,
        name: &Spanned<String>,
        targs: &[Spanned<TypeExpr>],
        fields: &[(Spanned<String>, Spanned<Expr>)],
        span: &Span,
        expected: Option<Ty>,
    ) -> Option<usize> {
        let g = self.generic_structs[&name.0].clone();
        let owner = format!("`{}`", name.0);
        if !targs.is_empty() {
            let gargs = self.resolve_gargs(&g.params, targs, span, &owner, false)?;
            return self.instantiate(g.template, gargs);
        }
        if let Some(Type::Struct(sid)) = expected.map(|t| t.base) {
            if instance_of(sid).map(|i| i.0) == Some(g.template) {
                return Some(sid);
            }
        }
        let vars: Vec<GP> = g.params.iter().map(|p| p.1).collect();
        let mut env = Env::default();
        let tfields = self.structs[&g.template].fields.clone();
        for literal_pass in [false, true] {
            for (fname, value) in fields {
                if is_untyped_literal(&value.0) != literal_pass {
                    continue;
                }
                let Some((_, ft)) = tfields.iter().find(|(n, _)| *n == fname.0) else { continue };
                if self.needs_context(&value.0) {
                    continue;
                }
                self.want_ptr = ft.base.ptr().is_some() && matches!(value.0, Expr::AddrOf { .. });
                let t = self.peek_type_in(&strip_marker(value), Ctx::Read);
                self.want_ptr = false;
                // A field that keeps a borrow (`&'a mut T item;`): `T` is the borrowed type.
                let fb = match ft.base {
                    Type::Borrow(b) => crate::types::borrow_info(b).0,
                    other => other,
                };
                if !t.is_unknown() {
                    self.unify(fb, t.base, &mut env, &vars);
                }
            }
            self.bind_fn_bounds(&g.params, &mut env, &vars, &Env::default());
        }
        let missing: Vec<&str> = g
            .params
            .iter()
            .filter(|(_, gp)| match gp {
                GP::Type(p) => !env.types.contains_key(p),
                GP::Const(c) => !env.lens.contains_key(c),
            })
            .map(|p| p.0.as_str())
            .collect();
        if !missing.is_empty() {
            if fields.iter().any(|(_, v)| self.broken_lambda(v)) {
                return None;
            }
            let names: Vec<&str> = g.params.iter().map(|p| p.0.as_str()).collect();
            self.err(&name.1, format!("cannot tell what `{}` is in this `{}`", missing.join("`, `"), name.0))
                .help(format!("write the types: `{}<{}> {{ ... }}`", name.0, names.join(", ")));
            return None;
        }
        if !self.check_bounds(&g.params, &env, span, &owner) {
            return None;
        }
        let gargs: Vec<GArg> = g
            .params
            .iter()
            .map(|(_, gp)| match gp {
                GP::Type(p) => GArg::Type(env.types[p]),
                GP::Const(c) => GArg::Len(env.lens[c]),
            })
            .collect();
        self.instantiate(g.template, gargs)
    }

    /// `N` used as a value inside generic code.
    pub(super) fn use_const_param(&mut self, c: usize, name: &str, span: &Span) -> (Ty, Vec<Origin>) {
        let (_, t) = const_param(c);
        if self.lambda_depth > 0 {
            self.err(span, format!("a lambda cannot use the number parameter `{name}` (yet)"))
                .help("pass it to the lambda as a parameter");
            return plain(t);
        }
        self.const_uses.insert((span.start, span.end), (name.to_string(), t));
        plain(t)
    }

    // ----- generic enums -------------------------------------------------------

    /// `None`, `Tree::Empty` – a variant of a generic enum without data: its
    /// type comes only from where it goes, so it cannot help to find type arguments.
    /// So does an array of nothing else (`[None, None]`).
    pub(super) fn needs_context(&self, e: &Expr) -> bool {
        let e = match e {
            Expr::Own(i) => &i.0,
            Expr::Array(items) => return !items.is_empty() && items.iter().all(|i| self.needs_context(&i.0)),
            Expr::ArrayRepeat { value, .. } => return self.needs_context(&value.0),
            e => e,
        };
        matches!(e, Expr::Variant { ty, targs, args: VariantArgs::None, .. } if targs.is_empty() && self.generic_enums.contains_key(&ty.0))
    }

    /// A generic enum: its parameters and its template (`Tree<T>`).
    pub(super) fn declare_generic_enum(&mut self, e: &EnumDecl, copy: bool, has_data: bool) {
        let name = &e.name.0;
        let (params, scope) = self.make_generic_params(&e.generics, &e.wheres, &[], "enum");
        for (g, (pname, gp)) in e.generics.iter().zip(&params) {
            if matches!(gp, GP::Const(_)) {
                self.err(&g.name.1, format!("an enum cannot have the number parameter `{pname}` (yet)"))
                    .help("only structs have number parameters; an enum can take type parameters like `<T>`");
            }
        }
        let args: Vec<GArg> = params.iter().map(|p| garg_of(p.1)).collect();
        let names: Vec<&str> = params.iter().map(|p| p.0.as_str()).collect();
        let shown = format!("{name}<{}>", names.join(", "));
        let id = register_enum(&shown, copy);
        set_enum_instance(id, id, args.clone());
        self.enum_instances.insert((id, args), id);
        self.enum_ids.insert(name.clone(), id);
        self.enums.insert(
            id,
            EnumInfo {
                name: name.clone(),
                variants: Vec::new(),
                has_data,
                repr: Type::I32,
                default: None,
            },
        );
        self.generic_enums.insert(name.clone(), GenericEnum { template: id, params, scope });
    }

    /// The enum `template` with these arguments (`Option<i32>`), made once and then reused.
    pub(super) fn instantiate_enum(&mut self, template: usize, args: Vec<GArg>) -> Option<usize> {
        if let Some(&id) = self.enum_instances.get(&(template, args.clone())) {
            return Some(id);
        }
        let base = self.enums.get(&template).map(|e| e.name.clone()).unwrap_or_default();
        let shown: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let name = format!("{base}<{}>", shown.join(", "));
        if name.len() > 1000 || self.enum_instances.len() > 20_000 {
            if !self.too_deep {
                self.too_deep = true;
                let start: String = name.chars().take(60).collect();
                self.err(&(0..0), format!("generic enums make a type that nests without end: `{start}...`"))
                    .help("a variant must not use its own enum with the parameter wrapped in another type, e.g. `W(Wrap<Option<T>>)` inside `enum Wrap<T>`");
            }
            return None;
        }
        // `Option<T>` is copied when `T` is (like `Result`); other enums as declared.
        let copy = if base == "Option" {
            args.iter().all(|a| match a {
                GArg::Type(t) => t.is_copy(),
                GArg::Len(_) => true,
            })
        } else {
            enum_is_copy(template)
        };
        let id = register_enum(&name, copy);
        set_enum_instance(id, template, args.clone());
        self.enum_instances.insert((template, args), id);
        let (has_data, repr, default) = {
            let t = &self.enums[&template];
            (t.has_data, t.repr, t.default)
        };
        self.enums.insert(id, EnumInfo { name: base, variants: Vec::new(), has_data, repr, default });
        if self.variants_ready {
            self.fill_enum_instance(id);
        } else {
            self.pending_enum_instances.push(id);
        }
        Some(id)
    }

    /// The variants of an instance: those of the template with the arguments put in.
    pub(super) fn fill_enum_instance(&mut self, id: usize) {
        let Some((template, args)) = enum_instance_of(id) else { return };
        let base = self.enums[&template].name.clone();
        let Some(g) = self.generic_enums.get(&base).cloned() else { return };
        let env = Self::env_of(&g.params, &args);
        let variants = self.enums[&template].variants.clone();
        let mut payloads = Vec::new();
        let mut out = Vec::new();
        for v in variants {
            let kind = match v.kind {
                VKind::Unit => VKind::Unit,
                VKind::Tuple(ts) => VKind::Tuple(ts.into_iter().map(|t| Ty { base: self.subst_type(t.base, &env), ..t }).collect()),
                VKind::Named(fs) => VKind::Named(fs.into_iter().map(|(n, t)| (n, Ty { base: self.subst_type(t.base, &env), ..t })).collect()),
            };
            match &kind {
                VKind::Unit => {}
                VKind::Tuple(ts) => payloads.extend(ts.iter().map(|t| t.base)),
                VKind::Named(fs) => payloads.extend(fs.iter().map(|f| f.1.base)),
            }
            out.push(VariantInfo { name: v.name, kind, value: v.value });
        }
        set_enum_payloads(id, payloads);
        self.enums.get_mut(&id).unwrap().variants = out;
    }

    pub(super) fn fill_pending_enum_instances(&mut self) {
        self.variants_ready = true;
        while let Some(id) = self.pending_enum_instances.pop() {
            self.fill_enum_instance(id);
        }
    }

    /// `Option<i32>`, `Tree<string>` written as a type.
    pub(super) fn generic_enum_type(&mut self, name: &str, args: &[Spanned<TypeExpr>], span: &Span) -> Option<Ty> {
        let g = self.generic_enums.get(name)?.clone();
        let gargs = self.resolve_gargs(&g.params, args, span, &format!("`{name}`"), true)?;
        if gargs.iter().any(|a| matches!(a, GArg::Type(Type::Void))) {
            self.err(span, format!("`void` cannot be a type argument of `{name}`"));
            return None;
        }
        let id = self.instantiate_enum(g.template, gargs)?;
        Some(Ty::value(Type::Enum(id)))
    }

    /// The enum a variant value of a generic enum belongs to: from the written
    /// arguments (`Option<i32>::None`), from where the value goes, or from the data.
    pub(super) fn variant_enum(
        &mut self,
        ty: &Spanned<String>,
        targs: &[Spanned<TypeExpr>],
        variant: &Spanned<String>,
        args: &VariantArgs,
        span: &Span,
        expected: Option<Ty>,
    ) -> Option<usize> {
        let g = self.generic_enums[&ty.0].clone();
        let owner = format!("`{}`", ty.0);
        if !targs.is_empty() {
            let gargs = self.resolve_gargs(&g.params, targs, span, &owner, true)?;
            return self.instantiate_enum(g.template, gargs);
        }
        if let Some(Type::Enum(eid)) = expected.map(|t| t.base) {
            if enum_instance_of(eid).map(|i| i.0) == Some(g.template) {
                return Some(eid);
            }
        }
        let vars: Vec<GP> = g.params.iter().map(|p| p.1).collect();
        let mut env = Env::default();
        let tvariants = self.enums[&g.template].variants.clone();
        if let Some(v) = tvariants.iter().find(|v| v.name == variant.0) {
            let pairs: Vec<(Ty, &Spanned<Expr>)> = match (&v.kind, args) {
                (VKind::Tuple(ts), VariantArgs::Tuple(given, _)) => ts.iter().copied().zip(given.iter()).collect(),
                (VKind::Named(fs), VariantArgs::Named(given)) => given
                    .iter()
                    .filter_map(|(n, e)| fs.iter().find(|f| f.0 == n.0).map(|f| (f.1, e)))
                    .collect(),
                _ => Vec::new(),
            };
            for literal_pass in [false, true] {
                for (pt, value) in &pairs {
                    if is_untyped_literal(&value.0) != literal_pass {
                        continue;
                    }
                    if self.needs_context(&value.0) {
                    continue;
                }
                let t = self.peek_type_in(&strip_marker(value), Ctx::Read);
                    if !t.is_unknown() {
                        self.unify(pt.base, t.base, &mut env, &vars);
                    }
                }
            }
        }
        let missing: Vec<&str> = g
            .params
            .iter()
            .filter(|(_, gp)| match gp {
                GP::Type(p) => !env.types.contains_key(p),
                GP::Const(_) => false,
            })
            .map(|p| p.0.as_str())
            .collect();
        if !missing.is_empty() {
            let names: Vec<&str> = g.params.iter().map(|p| p.0.as_str()).collect();
            let example = if ty.0 == "Option" {
                format!("write the type where the value goes, e.g. `Option<i32> x = {};`, or `Option<i32>.{}`", variant.0, variant.0)
            } else {
                format!("write the type where the value goes, e.g. `{0}<i32> x = ...;`, or `{0}<{1}>::{2}`", ty.0, names.join(", "), variant.0)
            };
            self.err(span, format!("cannot tell what `{}` is in this `{}`", missing.join("`, `"), ty.0))
                .help(example);
            return None;
        }
        if !self.check_bounds(&g.params, &env, span, &owner) {
            return None;
        }
        let gargs: Vec<GArg> = g
            .params
            .iter()
            .map(|(_, gp)| match gp {
                GP::Type(p) => GArg::Type(env.types[p]),
                GP::Const(c) => GArg::Len(env.lens.get(c).copied().unwrap_or(0)),
            })
            .collect();
        self.instantiate_enum(g.template, gargs)
    }

    /// `Shape::unit()`, `Tree<i32>::leaf(3)` – a function without `this` of an enum.
    pub(super) fn enum_static_call(
        &mut self,
        ty: &Spanned<String>,
        targs: &[Spanned<TypeExpr>],
        name: &Spanned<String>,
        fn_targs: &[Spanned<TypeExpr>],
        args: &[Spanned<Expr>],
        span: &Span,
        expected: Option<Ty>,
    ) -> (Ty, Vec<Origin>) {
        let eid = self.enum_ids[&ty.0];
        let key = (crate::types::ENUM_KEY + eid, name.0.clone());
        let Some(sig) = self.methods.get(&key).cloned() else {
            unreachable!("checked by the caller")
        };
        if sig.receiver.is_some() {
            self.err(&name.1, format!("`{}` takes `this`; call it on a value", name.0))
                .help(format!("e.g. `value.{}(...)`", name.0));
            self.check_args_read(args);
            return unknown();
        }
        let what = format!("`{}::{}`", ty.0, name.0);
        let fkey = format!("{}::{}", ty.0, name.0);
        if !self.generic_enums.contains_key(&ty.0) {
            if let Some(a) = targs.first() {
                self.err(&a.1, format!("`{}` has no type parameters", ty.0))
                    .help(format!("write `{}::{}(...)`", ty.0, name.0));
            }
            if let Some((gp, scope)) = self.method_generics.get(&key).cloned() {
                let g = GenericFn { params: gp, scope, sig: sig.params, ret: sig.ret };
                return self.own_generic_call(&g, fn_targs, args, span, expected, what, fkey);
            }
            if let Some(a) = fn_targs.first() {
                self.no_targs(&a.1, &what, &name.0);
                self.check_args_read(args);
                return unknown();
            }
            let ft = Ty::value(intern_fn(sig.params, sig.ret));
            self.const_call(Some(&fkey), span, &what);
            self.set_call_effects(Some(fkey));
            return self.call_with(ft, args, span, what, Vec::new());
        }
        let Some(&i) = self.method_impl.get(&key) else {
            self.check_args_read(args);
            return unknown();
        };
        let Some(Some(info)) = self.impl_infos.get(i).cloned() else {
            self.check_args_read(args);
            return unknown();
        };
        let g = GenericFn { params: info.params.clone(), scope: info.scope.clone(), sig: sig.params, ret: sig.ret };
        let explicit = if targs.is_empty() { None } else { Some(targs) };
        self.static_call_of(key.0, g, explicit, ty, name, fn_targs, args, span, expected)
    }
}

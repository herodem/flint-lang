//! Default type parameters of traits: `trait Equatable<T = Self>` (like Rust).
//!
//! A trait whose parameters all have a default stands for two traits here. The
//! plain one (`Equatable`) has the defaults in the place of its parameters; it is
//! what `impl Equatable for X` and `where T : Equatable` mean. The other one, with
//! `TRAIT_MARK` after its name, has the parameters: `impl Equatable<U[]> for X`.
//! A type that has the plain one also has the other one with the defaults
//! (see `types::implements` and `trait_args_of`). `modules` makes the two
//! declarations; this file turns the uses to the right one.

use crate::tables::HashMap;

use crate::ast::*;
use crate::types::TRAIT_MARK;

/// The parameters of a trait and their defaults, with full names.
type Params = Vec<(String, Option<Spanned<TypeExpr>>)>;

fn named(name: &str, span: Span) -> Spanned<TypeExpr> {
    (TypeExpr::Named { name: name.to_string(), mark: Mode::Read, legacy: None }, span)
}

/// The type with other types in the place of some names (`List<Self>` for `Point`).
fn fill(t: &TypeExpr, with: &HashMap<String, TypeExpr>) -> TypeExpr {
    let mut t = t.clone();
    fn go(t: &mut TypeExpr, with: &HashMap<String, TypeExpr>) {
        match t {
            // (a computed number uses no type of the trait)
            TypeExpr::Value { .. } => {}
            TypeExpr::Named { name, .. } => {
                if let Some(other) = with.get(name) {
                    *t = other.clone();
                }
            }
            TypeExpr::Tuple { elems, .. } => elems.iter_mut().for_each(|e| go(&mut e.0, with)),
            TypeExpr::Generic { args, .. } => args.iter_mut().for_each(|e| go(&mut e.0, with)),
            TypeExpr::Array { elem, .. } | TypeExpr::Ptr { elem, .. } | TypeExpr::Lifetime { inner: elem, .. } => go(&mut elem.0, with),
            TypeExpr::Func { ret, params, .. } => {
                go(&mut ret.0, with);
                params.iter_mut().for_each(|p| go(&mut p.1 .0, with));
            }
        }
    }
    go(&mut t, with);
    t
}

/// Fills in the arguments that are not written. The new name of the trait when
/// it is one of the two of `Equatable`.
fn complete(params: &Params, tr: &str, args: &mut Vec<Spanned<TypeExpr>>, this: &TypeExpr, span: &Span) -> Option<String> {
    if args.len() > params.len() {
        return params.iter().all(|p| p.1.is_some()).then(|| format!("{tr}{TRAIT_MARK}"));
    }
    let mut full: Vec<Spanned<TypeExpr>> = Vec::new();
    let mut plain = params.iter().all(|p| p.1.is_some());
    let only_self = HashMap::from_iter([("Self".to_string(), this.clone())]);
    let mut known = only_self.clone();
    for (i, (name, default)) in params.iter().enumerate() {
        let default = default.as_ref().map(|d| (fill(&d.0, &known), span.clone()));
        let given = args.get(i).cloned();
        plain &= match (&given, &default) {
            (Some(g), Some(d)) => type_expr_text(&fill(&g.0, &only_self)) == type_expr_text(&d.0),
            _ => true,
        };
        match given.or(default) {
            Some(a) => {
                known.insert(name.clone(), a.0.clone());
                full.push(a);
            }
            // A parameter without a default is missing: the checker says so.
            None => return None,
        }
    }
    if plain {
        args.clear();
        return None;
    }
    *args = full;
    params.iter().all(|p| p.1.is_some()).then(|| format!("{tr}{TRAIT_MARK}"))
}

/// The declaration that `Equatable<X>` in `(this as Equatable<X>)::name` means, with all
/// its arguments; `marked` is the one with the parameters.
pub fn choose(marked: &TraitDecl, tr: &str, args: &mut Vec<Spanned<TypeExpr>>, this: &TypeExpr, span: &Span) -> String {
    let params: Params = marked.generics.iter().map(|g| (g.name.0.clone(), g.default.clone())).collect();
    complete(&params, tr, args, this, span).unwrap_or_else(|| tr.to_string())
}

fn wheres(traits: &HashMap<String, Params>, list: &mut [WhereClause]) {
    for w in list {
        let this = named(&w.param.0, w.param.1.clone()).0;
        for (tr, args) in w.traits.iter_mut().zip(&mut w.trait_args) {
            let Some(params) = traits.get(&tr.0) else { continue };
            if let Some(n) = complete(params, &tr.0, args, &this, &tr.1) {
                tr.0 = n;
            }
        }
    }
}

/// For a method that is the default body `tr::name` of a trait (`S::name[f64]`): the
/// parameters of the trait with the types they stand for, as written (`[(T, f64)]`).
pub fn default_body_args<'a>(p: &'a Program, method: &str, default: &str) -> Vec<(String, &'a ImplBlock, TypeExpr)> {
    let (Some((ty, name)), Some((tr, _))) = (split_method(method), default.rsplit_once("::")) else { return Vec::new() };
    let Some(imp) = p.impls.iter().find(|i| {
        i.target.0 == ty && i.trait_name.as_ref().is_some_and(|t| t.0 == tr) && variant_name(base_method_name(name), &i.trait_args) == name
    }) else {
        return Vec::new();
    };
    if !imp.trait_args.is_empty() {
        let Some(t) = p.traits.iter().find(|t| t.name.0 == tr) else { return Vec::new() };
        return t.generics.iter().zip(&imp.trait_args).map(|(g, a)| (g.name.0.clone(), imp, a.0.clone())).collect();
    }
    // The plain declaration of a trait with defaults.
    let marked = format!("{tr}{TRAIT_MARK}");
    let Some(t) = p.traits.iter().find(|t| t.name.0 == marked) else { return Vec::new() };
    let mut known = HashMap::from_iter([("Self".to_string(), imp.target_type())]);
    let mut out = Vec::new();
    for g in &t.generics {
        let Some(d) = &g.default else { continue };
        let d = fill(&d.0, &known);
        known.insert(g.name.0.clone(), d.clone());
        out.push((g.name.0.clone(), imp, d));
    }
    out
}

/// Turns every use of a trait with defaults to the right one of its two declarations.
pub fn apply(p: &mut Program) {
    let traits: HashMap<String, Params> = p
        .traits
        .iter()
        .filter(|t| t.generics.iter().any(|g| g.default.is_some()))
        .map(|t| (t.name.0.trim_end_matches(TRAIT_MARK).to_string(), t.generics.iter().map(|g| (g.name.0.clone(), g.default.clone())).collect()))
        .collect();
    if traits.is_empty() {
        return;
    }
    let func = |f: &mut Func| wheres(&traits, &mut f.wheres);
    p.structs.iter_mut().for_each(|s| wheres(&traits, &mut s.wheres));
    p.enums.iter_mut().for_each(|s| wheres(&traits, &mut s.wheres));
    p.funcs.iter_mut().for_each(func);
    for t in &mut p.traits {
        wheres(&traits, &mut t.assoc_bounds);
        t.methods.iter_mut().for_each(|m| func(&mut m.func));
    }
    for imp in &mut p.impls {
        wheres(&traits, &mut imp.wheres);
        imp.methods.iter_mut().for_each(|m| func(&mut m.func));
        let this = imp.target_type();
        let Some(tr) = &mut imp.trait_name else { continue };
        let Some(params) = traits.get(&tr.0) else { continue };
        if let Some(n) = complete(params, &tr.0, &mut imp.trait_args, &this, &tr.1) {
            tr.0 = n;
        }
        for m in &mut imp.methods {
            let base = base_method_name(&m.func.name.0).to_string();
            m.func.name.0 = variant_name(&base, &imp.trait_args);
        }
    }
}

//! Where names are declared, for editors: `flint def` (Go to Definition,
//! hover) and `flint refs` (Find All References).
//!
//! Most names are found by walking the merged program (local variables,
//! functions, types, `Type::name`, enum variants, struct literals). What
//! needs types – `value.field`, `value.method()`, a short `match` case such
//! as `Circle(r)` – is recorded by the checker while it checks the program
//! (`record`), so it also works when the program has errors elsewhere.
//! When a file cannot even be parsed, declarations are looked up by their
//! text (`fn name`, `struct Name`, ...).

use std::cell::RefCell;
use crate::tables::{HashMap, HashSet};

use crate::ast::*;
use crate::modules::Project;

/// What a name found by the checker refers to.
#[derive(Debug, Clone)]
pub enum Target {
    /// A field of a struct (the struct's declared name, without `<...>`).
    Field(String, String),
    /// A method or `Type::function` of a struct or enum.
    Method(String, String),
    /// A method of a trait (called on a value of a type parameter).
    TraitMethod(String, String),
    /// A variant of an enum.
    Variant(String, String),
}

#[derive(Default)]
struct Recorder {
    uses: Vec<(Span, Target)>,
    /// Type of every variable by the span of its name (for hover).
    types: HashMap<(usize, usize), String>,
}

thread_local! {
    static REC: RefCell<Option<Recorder>> = const { RefCell::new(None) };
}

/// Starts recording (only `flint def` / `flint refs` do; checking is not slowed down otherwise).
pub fn start() {
    REC.with(|r| *r.borrow_mut() = Some(Recorder::default()));
}

fn take() -> Recorder {
    REC.with(|r| r.borrow_mut().take()).unwrap_or_default()
}

pub fn enabled() -> bool {
    REC.with(|r| r.borrow().is_some())
}

/// The checker found what the name at `at` refers to.
pub fn record(at: &Span, target: Target) {
    REC.with(|r| {
        if let Some(r) = r.borrow_mut().as_mut() {
            r.uses.push((at.clone(), target));
        }
    });
}

/// The checker declared a variable `name` (at `at`) of type `ty`.
pub fn record_type(at: &Span, ty: String) {
    REC.with(|r| {
        if let Some(r) = r.borrow_mut().as_mut() {
            r.types.insert((at.start, at.end), ty);
        }
    });
}

/// A trait without the mark of its declaration with parameters (see trait_defaults.rs).
fn plain_trait(tr: &str) -> &str {
    tr.trim_end_matches(crate::types::TRAIT_MARK)
}

/// `Pair<i32>` → `Pair`.
fn base(name: &str) -> &str {
    if name.starts_with('(') {
        return name;
    }
    name.split('<').next().unwrap_or(name).trim()
}

// ----- declarations ----------------------------------------------------------

#[derive(Default)]
struct Index {
    /// Functions, structs, enums, traits, type aliases, globals (full names).
    items: HashMap<String, Span>,
    /// (type, method) of `impl Type` and `impl Trait for Type`.
    methods: HashMap<(String, String), Span>,
    /// (trait, method)
    trait_methods: HashMap<(String, String), Span>,
    /// (type, trait) of `impl Trait for Type`.
    impl_traits: Vec<(String, String)>,
    fields: HashMap<(String, String), Span>,
    variants: HashMap<(String, String), Span>,
    /// (enum, variant, field) of `Rect { f64 w, f64 h }`.
    variant_fields: HashMap<(String, String, String), Span>,
    /// `type Shapes = List<Shape>;`: the name the alias stands for.
    aliases: HashMap<String, String>,
    /// (trait, type) of `type Output;` in a trait.
    assoc: HashMap<(String, String), Span>,
    /// The traits of an associated type (`type Error : Error;`), by its place.
    assoc_bounds: HashMap<usize, Vec<String>>,
    /// The traits each trait asks for (`trait DerefMut : Deref`).
    supers: HashMap<String, Vec<String>>,
}

impl Index {
    fn new(p: &Program) -> Index {
        let mut x = Index::default();
        let mut item = |n: &Spanned<String>| {
            if n.1.start < n.1.end {
                x.items.entry(n.0.clone()).or_insert(n.1.clone());
            }
        };
        p.aliases.iter().for_each(|a| item(&a.name));
        p.structs.iter().for_each(|s| item(&s.name));
        p.enums.iter().for_each(|e| item(&e.name));
        p.traits.iter().for_each(|t| item(&t.name));
        p.funcs.iter().for_each(|f| item(&f.name));
        p.globals.iter().for_each(|g| item(&g.name));
        for a in &p.aliases {
            if let TypeExpr::Named { name, .. } | TypeExpr::Generic { name, .. } = &a.target.0 {
                x.aliases.insert(a.name.0.clone(), name.clone());
            }
        }
        for s in &p.structs {
            for f in &s.fields {
                x.fields.insert((s.name.0.clone(), f.name.0.clone()), f.name.1.clone());
            }
        }
        for e in &p.enums {
            for v in &e.variants {
                if v.name.1.start < v.name.1.end {
                    x.variants.insert((e.name.0.clone(), v.name.0.clone()), v.name.1.clone());
                }
                if let VariantData::Named(fs) = &v.data {
                    for f in fs {
                        x.variant_fields.insert((e.name.0.clone(), v.name.0.clone(), f.name.0.clone()), f.name.1.clone());
                    }
                }
            }
        }
        for t in &p.traits {
            for m in &t.methods {
                x.trait_methods.insert((plain_trait(&t.name.0).to_string(), m.func.name.0.clone()), m.func.name.1.clone());
            }
            for a in &t.assoc {
                x.assoc.insert((plain_trait(&t.name.0).to_string(), a.0.clone()), a.1.clone());
            }
            for w in &t.assoc_bounds {
                if let Some(a) = t.assoc.iter().find(|a| a.0 == w.param.0) {
                    x.assoc_bounds.insert(a.1.start, w.traits.iter().map(|t| t.0.clone()).collect());
                }
            }
            x.supers.insert(plain_trait(&t.name.0).to_string(), t.supers.iter().map(|s| plain_trait(&s.0).to_string()).collect());
        }
        for imp in &p.impls {
            let target = base(&imp.target.0).to_string();
            for m in &imp.methods {
                x.methods.entry((target.clone(), m.func.name.0.clone())).or_insert(m.func.name.1.clone());
            }
            if let Some(t) = &imp.trait_name {
                x.impl_traits.push((target, plain_trait(&t.0).to_string()));
            }
        }
        x
    }

    /// The type a name stands for, through `type Name = ...;`.
    fn owner<'a>(&'a self, ty: &'a str) -> &'a str {
        let mut ty = base(ty);
        for _ in 0..16 {
            match self.aliases.get(ty) {
                Some(t) => ty = base(t),
                None => break,
            }
        }
        ty
    }

    /// The trait among `traits` and those they ask for that has the associated type `name`.
    fn assoc_type(&self, traits: &[String], name: &str) -> Option<Span> {
        let mut all: Vec<&str> = traits.iter().map(|t| plain_trait(t)).collect();
        let mut i = 0;
        while let Some(t) = all.get(i).copied() {
            if let Some(s) = self.assoc.get(&(t.to_string(), name.to_string())) {
                return Some(s.clone());
            }
            for s in self.supers.get(t).into_iter().flatten() {
                if !all.contains(&s.as_str()) {
                    all.push(s);
                }
            }
            i += 1;
        }
        None
    }

    /// The method `name` of the traits `traits` and of those they ask for.
    fn method_of_traits(&self, traits: &[String], name: &str) -> Option<Span> {
        let mut all: Vec<&str> = traits.iter().map(|t| plain_trait(t)).collect();
        let mut i = 0;
        while let Some(t) = all.get(i).copied() {
            if let Some(s) = self.trait_methods.get(&(t.to_string(), name.to_string())) {
                return Some(s.clone());
            }
            for s in self.supers.get(t).into_iter().flatten() {
                if !all.contains(&s.as_str()) {
                    all.push(s);
                }
            }
            i += 1;
        }
        None
    }

    /// A method of a type: its own, or a default method of a trait it implements.
    fn method(&self, ty: &str, m: &str) -> Option<Span> {
        let ty = self.owner(ty);
        if let Some(s) = self.methods.get(&(ty.to_string(), m.to_string())) {
            return Some(s.clone());
        }
        self.impl_traits
            .iter()
            .filter(|(t, _)| t == ty)
            .find_map(|(_, tr)| self.trait_methods.get(&(tr.clone(), m.to_string())).cloned())
    }

    fn variant(&self, ty: &str, v: &str) -> Option<Span> {
        self.variants.get(&(self.owner(ty).to_string(), v.to_string())).cloned()
    }

    fn target(&self, t: &Target) -> Option<Span> {
        match t {
            Target::Field(s, f) => self.fields.get(&(base(s).to_string(), f.clone())).cloned(),
            Target::Method(ty, m) => self.method(ty, m),
            Target::TraitMethod(tr, m) => self.trait_methods.get(&(plain_trait(tr).to_string(), m.clone())).cloned(),
            Target::Variant(e, v) => self.variants.get(&(base(e).to_string(), v.clone())).cloned(),
        }
    }
}

// ----- walking the program ---------------------------------------------------

struct Walker<'a> {
    idx: &'a Index,
    /// (use, declaration)
    refs: Vec<(Span, Span)>,
    scopes: Vec<HashMap<String, Span>>,
    /// Type parameters `<T>` in scope.
    generics: Vec<HashMap<String, Span>>,
    this: Option<Span>,
    /// What `Self` is: the type of the `impl`, or nothing in a trait.
    self_type: Option<String>,
    /// The traits `Self` has here, and those of each type parameter.
    bounds: Vec<HashMap<String, Vec<String>>>,
    /// Declarations that are one name: a method of an `impl` and of its trait, a name in
    /// `Rect { w, h } =>` and the field.
    same: Vec<(Span, Span)>,
    /// The names in the braces of a pattern, by the place of its variant.
    patterns: Vec<(Span, Vec<Spanned<String>>)>,
}

impl Walker<'_> {
    fn link(&mut self, at: &Span, def: Option<Span>) {
        if let Some(d) = def {
            if d.start < d.end && at.start < at.end {
                self.refs.push((at.clone(), d));
            }
        }
    }

    fn decl(&mut self, n: &Spanned<String>) {
        if n.0 == "_" {
            return;
        }
        self.refs.push((n.1.clone(), n.1.clone()));
        if let Some(s) = self.scopes.last_mut() {
            s.insert(n.0.clone(), n.1.clone());
        }
    }

    fn local(&self, name: &str) -> Option<Span> {
        if name == "this" {
            return self.this.clone();
        }
        self.scopes.iter().rev().find_map(|s| s.get(name).cloned())
    }

    fn type_name(&self, name: &str) -> Option<Span> {
        let name = base(name);
        self.generics
            .iter()
            .rev()
            .find_map(|g| g.get(name).cloned())
            .or_else(|| self.idx.items.get(name).cloned())
    }

    fn generic_params(&mut self, g: &[GenericParam], wheres: &[WhereClause]) {
        let mut m = HashMap::default();
        for p in g {
            m.insert(p.name.0.clone(), p.name.1.clone());
            self.refs.push((p.name.1.clone(), p.name.1.clone()));
        }
        self.generics.push(m);
        let mut bounds: HashMap<String, Vec<String>> = HashMap::default();
        for w in wheres {
            bounds.entry(w.param.0.clone()).or_default().extend(w.traits.iter().map(|t| t.0.clone()));
        }
        self.bounds.push(bounds);
        g.iter().filter_map(|p| p.default.as_ref()).for_each(|t| self.ty(t));
        self.wheres(wheres);
    }

    fn end_params(&mut self) {
        self.generics.pop();
        self.bounds.pop();
    }

    fn wheres(&mut self, wheres: &[WhereClause]) {
        for w in wheres {
            self.type_use(&w.param.0, &w.param.1);
            for t in &w.traits {
                self.trait_use(t);
            }
            w.trait_args.iter().flatten().for_each(|t| self.ty(t));
            for (tr, assoc) in w.traits.iter().zip(&w.assoc) {
                for (name, t) in assoc {
                    let d = self.idx.assoc_type(std::slice::from_ref(&tr.0), &name.0);
                    self.link(&name.1, d);
                    self.ty(t);
                }
            }
        }
    }

    fn trait_use(&mut self, t: &Spanned<String>) {
        let d = self.idx.items.get(&t.0).or_else(|| self.idx.items.get(plain_trait(&t.0))).cloned();
        self.link(&t.1, d);
    }

    /// The traits a type parameter or `Self` has here.
    fn traits_of(&self, name: &str) -> Vec<String> {
        self.bounds.iter().filter_map(|b| b.get(name)).flatten().cloned().collect()
    }

    /// The traits of `T::Error`: what the traits of `T` ask of it.
    fn assoc_bounds(&self, name: &str) -> Vec<String> {
        let mut out = self.traits_of(name);
        if let Some((of, item)) = name.rsplit_once("::") {
            let of = if of.contains("::") { self.assoc_bounds(of) } else { self.traits_of(of) };
            if let Some(d) = self.idx.assoc_type(&of, item) {
                out.extend(self.idx.assoc_bounds.get(&d.start).into_iter().flatten().cloned());
            }
        }
        out
    }

    /// A name of a type, also `T::Item`: an associated type.
    fn type_use(&mut self, name: &str, at: &Span) {
        if let Some((of, item)) = name.rsplit_once("::") {
            let traits = self.traits_of(of);
            let traits = if traits.is_empty() && of.contains("::") { self.assoc_bounds(of) } else { traits };
            if of == "Self" || !traits.is_empty() || self.generics.iter().any(|g| g.contains_key(of)) {
                let d = self.type_name(of);
                self.link(at, d);
                let d = self.idx.assoc_type(&traits, item);
                self.link(at, d);
                return;
            }
        }
        let d = self.type_name(name);
        self.link(at, d);
    }

    fn ty(&mut self, t: &Spanned<TypeExpr>) {
        match &t.0 {
            TypeExpr::Named { name, .. } => self.type_use(name, &t.1),
            TypeExpr::Generic { name, args, .. } => {
                self.type_use(name, &t.1);
                args.iter().for_each(|a| self.ty(a));
            }
            TypeExpr::Tuple { elems, .. } => elems.iter().for_each(|a| self.ty(a)),
            TypeExpr::Value { calc, .. } => self.expr(calc),
            TypeExpr::Array { elem, calc: Some(c), .. } => {
                self.ty(elem);
                self.expr(c);
            }
            TypeExpr::Array { elem, len: Some(len), .. } => {
                self.ty(elem);
                match self.generics.iter().rev().find_map(|g| g.get(&len.0).cloned()) {
                    Some(d) => self.link(&len.1, Some(d)),
                    None => self.name_use(&len.0, &len.1),
                }
            }
            TypeExpr::Array { elem, .. } | TypeExpr::Ptr { elem, .. } | TypeExpr::Lifetime { inner: elem, .. } => self.ty(elem),
            TypeExpr::Func { ret, params, .. } => {
                self.ty(ret);
                params.iter().for_each(|(_, p)| self.ty(p));
            }
        }
    }

    fn program(&mut self, p: &Program) {
        for a in &p.aliases {
            self.refs.push((a.name.1.clone(), a.name.1.clone()));
            self.ty(&a.target);
        }
        for s in &p.structs {
            self.refs.push((s.name.1.clone(), s.name.1.clone()));
            self.generic_params(&s.generics, &s.wheres);
            for f in &s.fields {
                self.ty(&f.ty);
                self.refs.push((f.name.1.clone(), f.name.1.clone()));
            }
            self.end_params();
        }
        for e in &p.enums {
            if e.name.1.start == e.name.1.end {
                continue; // the built-in `Option`
            }
            self.refs.push((e.name.1.clone(), e.name.1.clone()));
            self.generic_params(&e.generics, &e.wheres);
            for v in &e.variants {
                self.refs.push((v.name.1.clone(), v.name.1.clone()));
                match &v.data {
                    VariantData::None => {}
                    VariantData::Tuple(ts) => ts.iter().for_each(|t| self.ty(t)),
                    VariantData::Named(fs) => {
                        for f in fs {
                            self.ty(&f.ty);
                            self.refs.push((f.name.1.clone(), f.name.1.clone()));
                        }
                    }
                }
            }
            if let Some(d) = &e.default {
                let v = self.idx.variants.get(&(e.name.0.clone(), d.0.clone())).cloned();
                self.link(&d.1, v);
            }
            self.end_params();
        }
        for t in &p.traits {
            self.refs.push((t.name.1.clone(), t.name.1.clone()));
            t.supers.iter().for_each(|s| self.trait_use(s));
            self.generic_params(&t.generics, &[]);
            // The associated types are names of types inside the trait.
            let mut names: HashMap<String, Span> = HashMap::default();
            let mut all: Vec<&str> = vec![plain_trait(&t.name.0)];
            let mut i = 0;
            while let Some(tr) = all.get(i).copied() {
                for ((of, name), at) in &self.idx.assoc {
                    if of == tr {
                        names.entry(name.clone()).or_insert(at.clone());
                    }
                }
                all.extend(self.idx.supers.get(tr).into_iter().flatten().map(String::as_str).filter(|s| !all.contains(s)).collect::<Vec<_>>());
                i += 1;
            }
            self.generics.push(names);
            self.refs.extend(t.assoc.iter().map(|a| (a.1.clone(), a.1.clone())));
            let mut bounds: HashMap<String, Vec<String>> = HashMap::default();
            bounds.insert("Self".to_string(), vec![t.name.0.clone()]);
            for w in &t.assoc_bounds {
                bounds.entry(w.param.0.clone()).or_default().extend(w.traits.iter().map(|t| t.0.clone()));
            }
            self.bounds.push(bounds);
            self.wheres(&t.assoc_bounds);
            for m in &t.methods {
                self.method(m);
            }
            self.end_params();
            self.end_params();
        }
        for imp in &p.impls {
            self.generic_params(&imp.generics, &imp.wheres);
            self.self_type = Some(imp.target.0.clone());
            self.bounds.push(HashMap::from_iter([("Self".to_string(), imp.trait_name.iter().map(|t| t.0.clone()).collect())]));
            self.generics.push(HashMap::default());
            if let Some(t) = &imp.trait_name {
                self.trait_use(t);
                imp.trait_args.iter().for_each(|a| self.ty(a));
                for (name, ty) in &imp.assoc {
                    self.refs.push((name.1.clone(), name.1.clone()));
                    if let Some(d) = self.idx.assoc_type(std::slice::from_ref(&t.0), &name.0) {
                        self.same.push((name.1.clone(), d));
                    }
                    self.ty(ty);
                }
                for m in &imp.methods {
                    let name = &m.func.name;
                    if let Some(d) = self.idx.trait_methods.get(&(plain_trait(&t.0).to_string(), base_method_name(&name.0).to_string())) {
                        self.same.push((name.1.clone(), d.clone()));
                    }
                }
            }
            match &imp.target_tuple {
                Some(t) => self.ty(t),
                None => {
                    // (`Point[]`, `T[N]`: the element)
                    let d = self.type_name(imp.target.0.split('[').next().unwrap_or_default());
                    self.link(&imp.target.1, d);
                    if let Some(n) = imp.target.0.strip_suffix(']').and_then(|t| t.split_once('[')).map(|t| t.1).filter(|n| !n.is_empty()) {
                        let d = self.type_name(n);
                        let end = imp.target.1.end - 1;
                        let n = n.trim_end_matches('\u{2B9}').len(); // (see `modules::PARAM_MARK`)
                        self.link(&(end - n..end), d);
                    }
                }
            }
            imp.target_args.iter().for_each(|a| self.ty(a));
            for m in &imp.methods {
                // A method of `impl Trait for Type` leads to the trait's method too
                // (references of the trait method find it).
                self.method(m);
            }
            self.self_type = None;
            self.end_params();
            self.end_params();
        }
        for f in &p.funcs {
            self.func(f, None);
        }
        for g in &p.globals {
            self.refs.push((g.name.1.clone(), g.name.1.clone()));
            if let Some(t) = &g.ty {
                self.ty(t);
            }
            if let Some(v) = &g.value {
                self.expr(v);
            }
        }
    }

    fn method(&mut self, m: &Method) {
        let this = m.receiver.as_ref().map(|r| r.1.clone());
        self.func(&m.func, this);
    }

    fn func(&mut self, f: &Func, this: Option<Span>) {
        if f.name.0 != "<lambda>" {
            self.refs.push((f.name.1.clone(), f.name.1.clone()));
        }
        self.generic_params(&f.generics, &f.wheres);
        self.ty(&f.ret);
        let new_this = this.or(self.this.clone());
        let outer_this = std::mem::replace(&mut self.this, new_this);
        self.scopes.push(HashMap::default());
        for p in &f.params {
            self.ty(&p.ty);
            self.decl(&p.name);
        }
        f.contracts.req.iter().for_each(|c| self.expr(c));
        // `result` leads to the type of the result.
        self.scopes.push(HashMap::from_iter([(RESULT.to_string(), f.ret.1.clone())]));
        f.contracts.ens.iter().for_each(|c| self.expr(c));
        self.scopes.pop();
        self.block(&f.body);
        self.scopes.pop();
        self.this = outer_this;
        self.end_params();
    }

    fn block(&mut self, b: &Block) {
        self.scopes.push(HashMap::default());
        for s in b {
            self.stmt(&s.0);
        }
        self.scopes.pop();
    }

    fn name_use(&mut self, name: &str, at: &Span) {
        if crate::assoc_consts::is_const_name(name) {
            return; // `Player::MAX_HP`: see `collect`
        }
        // (a `const` parameter `usize N` is a value too)
        let param = || self.generics.iter().rev().find_map(|g| g.get(name).cloned()).filter(|d| !self.idx.assoc.values().any(|a| a == d));
        let d = self.local(name).or_else(param).or_else(|| self.idx.items.get(name).cloned());
        self.link(at, d);
    }

    fn place(&mut self, p: &Place) {
        self.name_use(&p.root.0, &p.root.1);
        for s in &p.path {
            if let Seg::Index(i, _) = s {
                self.expr(i);
            }
        }
    }

    fn arms(&mut self, arms: &[MatchArm]) {
        for arm in arms {
            for p in &arm.pats {
                if let Some(en) = &p.enum_name {
                    let d = self.type_name(&en.0);
                    self.link(&en.1, d);
                    let v = self.idx.variant(&en.0, &p.name.0);
                    self.link(&p.name.1, v);
                }
                if let PatBinds::Named(names) = &p.bindings {
                    self.patterns.push((p.name.1.clone(), names.clone()));
                }
            }
            // `A(n) | B(n)`: one name for the body.
            for p in arm.pats.iter().skip(1) {
                for n in p.bindings.names() {
                    if let Some(first) = arm.pats[0].bindings.names().into_iter().find(|f| f.0 == n.0) {
                        self.same.push((n.1.clone(), first.1.clone()));
                    }
                }
            }
            self.scopes.push(HashMap::default());
            // (the first pattern last: the body uses its names)
            for p in arm.pats.iter().rev() {
                for n in p.bindings.names() {
                    self.decl(n);
                }
            }
            self.block(&arm.body);
            self.scopes.pop();
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Let { ty, name, value, .. } => {
                self.expr(value);
                if let Some(t) = ty {
                    self.ty(t);
                }
                self.decl(name);
            }
            Stmt::LetTuple { names, value } => {
                self.expr(value);
                for (_, n) in names {
                    self.decl(n);
                }
            }
            Stmt::Match { value, arms } => {
                self.expr(value);
                self.arms(arms);
            }
            Stmt::Asm { operands, .. } => {
                for o in operands {
                    match &o.place {
                        Some(p) => self.place(p),
                        None => self.expr(&o.value),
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
                self.scopes.push(HashMap::default());
                init.iter().for_each(|s| self.stmt(&s.0));
                if let Some(c) = cond {
                    self.expr(c);
                }
                step.iter().for_each(|s| self.stmt(&s.0));
                self.block(body);
                self.scopes.pop();
            }
            Stmt::Foreach { var, iter, body, .. } => {
                match iter {
                    ForeachIter::Items(e) => self.expr(e),
                    ForeachIter::Range { lo, hi, .. } => {
                        self.expr(lo);
                        self.expr(hi);
                    }
                }
                self.scopes.push(HashMap::default());
                self.decl(var);
                self.block(body);
                self.scopes.pop();
            }
            Stmt::Uninit { ty, name, .. } => {
                self.ty(ty);
                self.decl(name);
            }
            Stmt::Const { ty, name, value } => {
                self.ty(ty);
                self.expr(value);
                self.decl(name);
            }
            Stmt::Func(_) | Stmt::Break | Stmt::Continue | Stmt::Return(None) => {}
            Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Value(e) => self.expr(e),
            Stmt::DerefAssign { target, value } => {
                self.expr(target);
                self.expr(value);
            }
            Stmt::Unsafe(b) | Stmt::Block(b) | Stmt::ConstBlock(b) => self.block(b),
        }
    }

    /// `Type::name`: a function of the type, or a variant of an enum.
    fn type_member(&mut self, ty: &str, name: &Spanned<String>) {
        let traits = self.assoc_bounds(ty);
        let own = if ty == "Self" { self.self_type.clone() } else { None };
        let ty = own.as_deref().unwrap_or(ty);
        let d = self.idx.method(ty, &name.0).or_else(|| self.idx.variant(ty, &name.0)).or_else(|| self.idx.method_of_traits(&traits, &name.0));
        // `Shape::area(s)`: the method of a trait.
        let d = d.or_else(|| self.idx.method_of_traits(&[ty.to_string()], &name.0));
        self.link(&name.1, d);
    }

    fn expr(&mut self, e: &Spanned<Expr>) {
        match &e.0 {
            Expr::Spread(n) => self.name_use(n, &e.1),
            Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Char(_) | Expr::Str(_) | Expr::Bytes(_) | Expr::Dollar | Expr::Undefined => {}
            Expr::HasTrait(w) => self.wheres(std::slice::from_ref(&**w)),
            Expr::Var(n) => self.name_use(n, &e.1),
            Expr::Own(i) | Expr::MutOf(i) | Expr::Unary(_, i) | Expr::Try(i) | Expr::Deref(i) => self.expr(i),
            Expr::Cast { ty, inner } => {
                self.type_use(&ty.0, &ty.1);
                self.expr(inner);
            }
            Expr::Legacy { inner, .. } | Expr::AddrOf { inner, .. } => self.expr(inner),
            Expr::MutRef(p) => self.place(p),
            Expr::IncDec { place, .. } => self.place(place),
            Expr::Binary(l, _, r) => {
                self.expr(l);
                self.expr(r);
            }
            Expr::Tuple(v) | Expr::Array(v) => v.iter().for_each(|x| self.expr(x)),
            Expr::Match { value, arms } => {
                self.expr(value);
                self.arms(arms);
            }
            Expr::Ternary(a, b, c) => {
                self.expr(a);
                self.expr(b);
                self.expr(c);
            }
            Expr::Call(callee, args) => {
                self.expr(callee);
                args.iter().for_each(|a| self.expr(a));
            }
            Expr::Lambda(f) => self.func(f, None),
            Expr::ArrayRepeat { value, counts } => {
                self.expr(value);
                counts.iter().for_each(|c| self.expr(c));
            }
            Expr::Index { base, index } => {
                self.expr(base);
                self.expr(index);
            }
            Expr::Slice { base, lo, hi, .. } => {
                self.expr(base);
                self.expr(lo);
                self.expr(hi);
            }
            Expr::StructLit { name, targs, fields } => {
                let d = self.type_name(&name.0);
                self.link(&name.1, d);
                targs.iter().for_each(|t| self.ty(t));
                for (f, v) in fields {
                    let d = self.idx.fields.get(&(self.idx.owner(&name.0).to_string(), f.0.clone())).cloned();
                    self.link(&f.1, d);
                    self.expr(v);
                }
            }
            Expr::Field { base, .. } => self.expr(base),
            Expr::MethodCall { recv, method, targs, args, path, of } => {
                if let Some(c) = of {
                    let d = self.type_name(&c.name.0);
                    self.link(&c.name.1, d);
                    c.args.iter().for_each(|t| self.ty(t));
                }
                targs.iter().for_each(|t| self.ty(t));
                match &recv.0 {
                    Expr::Var(tn) if *path && self.local(tn).is_none() => {
                        self.type_use(tn, &recv.1);
                        self.type_member(tn, method);
                    }
                    _ => self.expr(recv),
                }
                args.iter().for_each(|a| self.expr(a));
            }
            Expr::Variant { ty, targs, variant, fn_targs, args } => {
                self.type_use(&ty.0, &ty.1);
                targs.iter().chain(fn_targs).for_each(|t| self.ty(t));
                self.type_member(&ty.0, variant);
                match args {
                    VariantArgs::None => {}
                    VariantArgs::Tuple(v, _) => v.iter().for_each(|x| self.expr(x)),
                    VariantArgs::Named(v) => {
                        for (f, x) in v {
                            let d = self.idx.variant_fields.get(&(self.idx.owner(&ty.0).to_string(), variant.0.clone(), f.0.clone())).cloned();
                            self.link(&f.1, d);
                            self.expr(x);
                        }
                    }
                }
            }
            Expr::PtrCast { ty, inner } => {
                self.ty(ty);
                self.expr(inner);
            }
            Expr::DerefIncDec { target, .. } => self.expr(target),
            Expr::Path { ty, targs, name, fn_targs } => {
                self.type_use(&ty.0, &ty.1);
                targs.iter().chain(fn_targs).for_each(|t| self.ty(t));
                self.type_member(&ty.0, name);
            }
            Expr::GenericFn { name, targs } => {
                let d = self.idx.items.get(&name.0).cloned();
                self.link(&name.1, d);
                targs.iter().for_each(|t| self.ty(t));
            }
        }
    }
}

// ----- answering -------------------------------------------------------------

/// Everything known about the names of a program: (use, declaration) pairs
/// and the types of variables.
pub struct Refs {
    pub pairs: Vec<(Span, Span)>,
    /// Declarations that are one name (see `Walker::same`).
    pub same: Vec<(Span, Span)>,
    /// The places of declarations that more than one function sees (all but variables and
    /// type parameters).
    pub shared: HashSet<usize>,
    types: HashMap<(usize, usize), String>,
}

/// Collects the references of a checked program (call `start` before checking it).
pub fn collect(program: &Program, project: &Project) -> Refs {
    let rec = take();
    let idx = Index::new(program);
    let mut w = Walker {
        idx: &idx,
        refs: Vec::new(),
        scopes: Vec::new(),
        generics: Vec::new(),
        this: None,
        self_type: None,
        bounds: Vec::new(),
        same: Vec::new(),
        patterns: Vec::new(),
    };
    w.program(program);
    let mut pairs = w.refs;
    let mut same = w.same;
    // `Shape::Rect { w, h } =>`, `Rect { w, h } =>`: the names are those of the fields.
    if !w.patterns.is_empty() {
        let variants: HashMap<(usize, usize), &(String, String)> = idx.variants.iter().map(|(k, s)| ((s.start, s.end), k)).collect();
        let mut of: HashMap<(usize, usize), &(String, String)> = pairs.iter().filter_map(|(u, d)| Some(((u.start, u.end), *variants.get(&(d.start, d.end))?))).collect();
        let short: Vec<(Span, Span)> = rec.uses.iter().filter(|(_, t)| matches!(t, Target::Variant(..))).filter_map(|(u, t)| Some((u.clone(), idx.target(t)?))).collect();
        of.extend(short.iter().filter_map(|(u, d)| Some(((u.start, u.end), *variants.get(&(d.start, d.end))?))));
        for (at, names) in &w.patterns {
            let Some((e, v)) = of.get(&(at.start, at.end)) else { continue };
            for n in names {
                if let Some(d) = idx.variant_fields.get(&(e.clone(), v.clone(), n.0.clone())) {
                    same.push((n.1.clone(), d.clone()));
                }
            }
        }
    }
    for (at, t) in &rec.uses {
        if let Some(d) = idx.target(t) {
            // (the methods of operators have no name where they are used)
            if d.start < d.end && project.text(at).is_some_and(|t| t.starts_with(|c: char| c.is_alphabetic() || c == '_')) {
                pairs.push((at.clone(), d));
            }
        }
    }
    // Constants of types: `Player` and `MAX_HP` of `Player::MAX_HP`.
    for (ty_at, ty, at, decl) in &program.consts.uses {
        pairs.push((at.clone(), decl.clone()));
        if let Some(d) = idx.items.get(ty).filter(|d| d.start < d.end) {
            pairs.push((ty_at.clone(), d.clone()));
        }
    }
    // `use physics::Body;`, `use physics::{Body as B};`
    for (at, full) in &project.names {
        if let Some(d) = idx.items.get(full) {
            pairs.push((at.clone(), d.clone()));
        }
    }
    pairs.sort_by_key(|p| (p.0.start, p.0.end));
    pairs.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
    let mut shared: HashSet<usize> = idx.items.values().map(|s| s.start).collect();
    shared.extend(idx.methods.values().chain(idx.trait_methods.values()).chain(idx.fields.values()).chain(idx.variants.values()).chain(idx.variant_fields.values()).chain(idx.assoc.values()).map(|s| s.start));
    shared.extend(program.consts.uses.iter().map(|u| u.3.start));
    Refs { pairs, same, shared, types: rec.types }
}

impl Refs {
    /// The reference at a byte offset: the smallest use that contains it.
    pub fn at(&self, offset: usize) -> Option<&(Span, Span)> {
        self.pairs
            .iter()
            .filter(|(u, _)| u.start <= offset && offset <= u.end)
            .min_by_key(|(u, d)| (u.end - u.start, (d == u) as u8))
    }

    pub fn type_of(&self, def: &Span) -> Option<&String> {
        self.types.get(&(def.start, def.end))
    }
}

/// Text shown when hovering a name declared at `def`: the declaration (up to
/// its body) and the `//` comments right above it.
pub fn hover_text(project: &Project, def: &Span, ty: Option<&String>) -> String {
    let f = &project.files[project.file_at(def.start)];
    let (mut decl, doc) = declaration(project, def);
    let mut out = String::new();
    match ty {
        Some(t) if !t.is_empty() && t != "?" => {
            let name = f.src.get(def.start.saturating_sub(f.base)..def.end.saturating_sub(f.base)).unwrap_or_default();
            let shown = crate::report::tidy_text(t);
            out.push_str(&format!("```flint\n{shown} {name}\n```"));
        }
        _ => {
            // `p := Point { ... }`: only the left side.
            if let Some(i) = decl.find(" := ").or_else(|| decl.find(" = ")).filter(|_| ty.is_some()) {
                decl.truncate(i);
            }
            out.push_str(&format!("```flint\n{decl}\n```"));
        }
    }
    if !doc.is_empty() {
        out.push_str("\n\n");
        out.push_str(&doc);
    }
    out.push_str(&format!("\n\n*{}*", f.name.replace('\\', "/")));
    out
}

/// The declaration of the name at `def` (up to its body) and the `//` comments above it.
pub fn declaration(project: &Project, def: &Span) -> (String, String) {
    let f = &project.files[project.file_at(def.start)];
    let src = &f.src;
    let start = def.start.saturating_sub(f.base).min(src.len());
    let end = def.end.saturating_sub(f.base).min(src.len()).max(start);
    let line_start = src[..start].rfind('\n').map_or(0, |i| i + 1);
    let mut doc: Vec<&str> = Vec::new();
    let mut ls = line_start;
    while ls > 0 {
        let prev_start = src[..ls - 1].rfind('\n').map_or(0, |i| i + 1);
        let line = src[prev_start..ls - 1].trim();
        if let Some(c) = line.strip_prefix("//") {
            doc.push(c.trim_start_matches('/').trim());
            ls = prev_start;
        } else {
            break;
        }
    }
    doc.reverse();
    // The declaration around the name: back to `{`, `;`, `,`, `(` or the start
    // of the line, forward to `{`, `;`, `,`, `)`, `=>` or the end of the line
    // (outside of brackets).
    let bytes = src.as_bytes();
    let mut from = start;
    let mut depth = 0i32;
    while from > 0 {
        let c = bytes[from - 1];
        match c {
            b')' | b']' | b'>' => depth += 1,
            b'(' | b'[' | b'<' if depth > 0 => depth -= 1,
            b'\n' | b'{' | b'}' | b';' | b'(' | b'[' | b'<' => break,
            b',' if depth == 0 => break,
            _ => {}
        }
        from -= 1;
    }
    // `struct Pos { f64 x; }` on one line: the comment is about the struct.
    if !src[line_start..from].trim_start_matches([' ', '\t']).is_empty() {
        doc.clear();
    }
    let mut to = end;
    depth = 0;
    while to < bytes.len() && to - end < 400 {
        let c = bytes[to];
        match c {
            b'(' | b'[' | b'<' => depth += 1,
            b')' | b']' | b'>' if depth > 0 => depth -= 1,
            b'=' if bytes.get(to + 1) == Some(&b'>') => break,
            b'-' if bytes.get(to + 1) == Some(&b'>') => {}
            b'\n' | b'{' | b'}' | b';' | b')' | b']' | b'>' => break,
            b',' if depth == 0 => break,
            _ => {}
        }
        to += 1;
    }
    let decl: String = src[from..to].split_whitespace().collect::<Vec<_>>().join(" ");
    let decl = decl.trim_end_matches(['{', ' ']).trim_start_matches("pub ").to_string();
    (decl, doc.join("\n"))
}

/// Declarations found by their text, for files that cannot be parsed:
/// `fn name`, `struct Name`, `enum Name`, `trait Name`, `type Name`,
/// `const T NAME`, `static T NAME`, and in the file being edited also
/// `name :=` before the cursor.
pub fn find_by_text(project: &Project, focus: usize, offset: usize) -> Option<Span> {
    let f = &project.files[focus];
    let local = offset.saturating_sub(f.base).min(f.src.len());
    let word = word_at(&f.src, local)?;
    let is_word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    // Variables declared before the cursor in this file (the nearest one).
    let mut best: Option<Span> = None;
    let src = f.src.as_bytes();
    for (i, _) in f.src.match_indices(word.as_str()) {
        if i >= local || (i > 0 && is_word(src[i - 1])) || src.get(i + word.len()).is_some_and(|&c| is_word(c)) {
            continue;
        }
        let after = f.src[i + word.len()..].trim_start();
        if after.starts_with(":=") || after.starts_with("= ") && word_before(&f.src, i).is_some() {
            best = Some(f.base + i..f.base + i + word.len());
        }
    }
    let keywords = ["fn", "struct", "enum", "trait", "type"];
    let order: Vec<usize> = std::iter::once(focus).chain((0..project.files.len()).filter(|&i| i != focus)).collect();
    for i in order {
        let file = &project.files[i];
        let s = file.src.as_bytes();
        for (at, _) in file.src.match_indices(word.as_str()) {
            if (at > 0 && is_word(s[at - 1])) || s.get(at + word.len()).is_some_and(|&c| is_word(c)) {
                continue;
            }
            let Some(prev) = word_before(&file.src, at) else { continue };
            let in_comment = file.src[..at].rsplit('\n').next().is_some_and(|l| l.contains("//"));
            if in_comment {
                continue;
            }
            let decl = keywords.contains(&prev.as_str())
                || (prev != "return" && file.src[at + word.len()..].trim_start().starts_with('=')
                    && file.src[..at].rsplit('\n').next().is_some_and(|l| {
                        let l = l.trim_start();
                        l.starts_with("const ") || l.starts_with("static ") || l.starts_with("pub const ") || l.starts_with("pub static ")
                    }));
            // `f64 side;` (a field), `i32 x;`, `(T s)`, `Rect { f64 w, f64 h }`
            let next = file.src[at + word.len()..].trim_start().chars().next();
            let typed = matches!(next, Some(';' | ',' | ')' | '}'))
                && !["return", "own", "mut", "in", "else", "break", "continue", "unsafe", "this"].contains(&prev.as_str())
                && !prev.chars().all(|c| c.is_ascii_digit());
            if decl || typed {
                return Some(file.base + at..file.base + at + word.len());
            }
        }
    }
    best
}

/// The identifier at a byte offset (also just after it).
pub fn word_at(src: &str, offset: usize) -> Option<String> {
    let s = src.as_bytes();
    let is_word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut a = offset.min(s.len());
    if (a == s.len() || !is_word(s[a])) && a > 0 && is_word(s[a - 1]) {
        a -= 1;
    }
    if a >= s.len() || !is_word(s[a]) {
        return None;
    }
    let mut b = a;
    while a > 0 && is_word(s[a - 1]) {
        a -= 1;
    }
    while b < s.len() && is_word(s[b]) {
        b += 1;
    }
    let w = &src[a..b];
    (!w.as_bytes()[0].is_ascii_digit()).then(|| w.to_string())
}

/// The word right before byte `at` (skipping spaces), e.g. `fn` in `fn name`.
fn word_before(src: &str, at: usize) -> Option<String> {
    let before = src[..at].trim_end();
    let w: String = before.chars().rev().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '>' || *c == '<' || *c == '*' || *c == ']' || *c == '[').collect();
    if w.is_empty() {
        return None;
    }
    Some(w.chars().rev().collect())
}

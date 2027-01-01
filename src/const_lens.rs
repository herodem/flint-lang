//! Lengths of arrays that need more than numbers and simple constants: `[0; seats(5)]`,
//! `i32[MAX * 2]`, `[0; TOTAL]` with `const i32 TOTAL = seats(5);`.
//!
//! A length is a part of a type, so the checker needs its value while it checks the
//! types. It leaves the program for a moment, like Rust: the value and what it uses
//! (the `const fn`s it calls, their types and constants) are taken out as a small
//! program, which is checked and run on its own. The result is remembered, so every
//! value is computed once. When everything is checked, the numbers are put into the
//! program (`write_lengths`), and the rest of the compiler sees only `i32[30]`.

use super::*;
use crate::assoc_consts::{walk_block, walk_expr, walk_func, walk_ty, Rewrite};
use std::cell::RefCell;
use std::sync::{Arc, Mutex};

/// The function of the small program whose last `const` is the value looked for.
pub const LENGTH_FN: &str = "length#fn";
/// Stands for the type of that `const`: any whole number.
pub(super) const ANY_NUMBER: &str = "length#type";
const NOT_A_NUMBER: &str = "the length of an array is a whole number";

/// What became of a length.
#[derive(Debug, Clone)]
pub(super) enum Length {
    Number(i128),
    /// Not known when compiling, or not a whole number.
    Other,
    /// It has an error, which is reported already.
    Failed,
    /// The length of a field that is needed to compute itself: the type is not
    /// looked at then (see `Known::open_types`).
    Open,
}

/// The lengths computed so far, shared with the small programs.
#[derive(Default)]
struct Known {
    done: HashMap<String, Result<Option<i128>, Vec<Diag>>>,
    /// Those being computed now, from the outside in.
    now: Vec<(String, Span)>,
    /// Types with a field whose length is being computed. That is fine (as in Rust) as
    /// long as computing it needs no value of the type:
    /// `struct Buf { u8[Buf::size()] data; }`.
    open_types: HashSet<String>,
}

thread_local! {
    static KNOWN: RefCell<Arc<Mutex<Known>>> = RefCell::default();
}

fn known<R>(f: impl FnOnce(&mut Known) -> R) -> R {
    KNOWN.with_borrow(|k| f(&mut k.lock().unwrap_or_else(|e| e.into_inner())))
}

/// Forgets the lengths of the program checked before.
pub(super) fn start() {
    if !in_part() {
        KNOWN.set(Default::default());
    }
}

/// Whether the program being checked is a small one made here.
pub(super) fn in_part() -> bool {
    known(|k| !k.now.is_empty())
}

/// Where a length is written. (The value of a constant of a trait is written once for
/// several types, with other names.)
fn place_key(span: &Span, text: &str) -> String {
    format!("{}..{}:{text}", span.start, span.end)
}

/// The text of a tree (`{:?}`) without the places in it (`12..15`).
fn without_places(tree: &str) -> String {
    let mut out = String::with_capacity(tree.len());
    let mut rest = tree;
    while let Some(c) = rest.chars().next() {
        let len = match c {
            // A text or a name stays as it is.
            '"' => {
                let mut escaped = false;
                let end = rest[1..].find(|c| {
                    let end = c == '"' && !escaped;
                    escaped = c == '\\' && !escaped;
                    end
                });
                end.map_or(rest.len(), |e| e + 2)
            }
            '0'..='9' => {
                let digits = |t: &str| t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
                let n = digits(rest);
                match rest[n..].strip_prefix("..") {
                    Some(end) => {
                        rest = &end[digits(end)..];
                        continue;
                    }
                    None => n,
                }
            }
            c => c.len_utf8(),
        };
        out.push_str(&rest[..len]);
        rest = &rest[len..];
    }
    out
}

fn expr_key(e: &Spanned<Expr>) -> String {
    let mut names: Vec<String> = Names::of(e).names.into_iter().collect();
    names.sort();
    place_key(&e.1, &names.join(","))
}

/// A `const` inside a function, for the lengths that use it.
#[derive(Clone)]
pub(super) struct LocalConst {
    ty: Spanned<TypeExpr>,
    name: Spanned<String>,
    value: Spanned<Expr>,
    /// The local constants its value uses.
    needs: Vec<usize>,
}

impl Checker<'_> {
    /// Notes a `const` of a function body (before it is declared: the names in the value
    /// are the older ones).
    pub(super) fn local_const(&self, ty: &Spanned<TypeExpr>, name: &Spanned<String>, value: &Spanned<Expr>) -> LocalConst {
        let mut names = Names::of(value);
        walk_ty(&mut names, &mut ty.clone());
        LocalConst { ty: ty.clone(), name: name.clone(), value: value.clone(), needs: self.local_consts_in(&names) }
    }

    fn local_consts_in(&self, names: &Names) -> Vec<usize> {
        names.names.iter().filter(|n| !self.global_ids.contains_key(*n)).filter_map(|n| self.lookup(n)).filter(|id| self.local_const_decls.contains_key(id) && self.vars[*id].global == Some(GlobalKind::Const)).collect()
    }

    /// The value of a length that is not computed from numbers and simple constants alone.
    pub(super) fn computed_length(&mut self, e: &Spanned<Expr>) -> Length {
        let names = Names::of(e);
        for n in &names.names {
            if self.global_decls.get(n).is_some_and(|g| g.kind != GlobalKind::Const) {
                return Length::Other;
            }
            match self.lookup(n) {
                Some(id) if self.vars[id].global.is_none() => return Length::Other,
                Some(_) => {}
                None => {
                    if self.find_gscope(n.split("::").next().unwrap_or(n)).is_some() || n == "Self" {
                        self.err(&e.1, format!("the length of an array cannot be computed from the type parameter `{n}`"))
                            .label("its value is known only when the type is")
                            .help("a length is a number, a value of `const`s and `const fn`s, or a number parameter alone (`i32[N]` with `<usize N>`), as in Rust");
                        return Length::Failed;
                    }
                }
            }
        }
        // A constant is computed once, wherever it is used.
        let key = match &e.0 {
            Expr::Var(n) => match self.lookup(n).filter(|_| !self.global_ids.contains_key(n)) {
                Some(id) => place_key(&self.vars[id].decl, n),
                None => n.clone(),
            },
            // (the same value at another place is the same length)
            _ => {
                let locals: Vec<String> = self.local_consts_in(&names).iter().map(|id| place_key(&self.vars[*id].decl, "")).collect();
                format!("{} {}", without_places(&format!("{:?}", e.0)), locals.join(" "))
            }
        };
        if let Some(found) = known(|k| k.done.get(&key).cloned()) {
            return self.length_found(found);
        }
        let around = known(|k| k.now.iter().position(|n| n.0 == key).map(|i| k.now[i..].to_vec()));
        if let Some(around) = around {
            if let Some(name) = self.fields_of.clone() {
                known(|k| k.open_types.insert(name));
                return Length::Open;
            }
            self.errors.push(needs_itself(&e.1, &around));
            return Length::Failed;
        }

        // The local constants, each after those it uses.
        let mut needed = std::collections::BTreeSet::new();
        let mut todo = self.local_consts_in(&names);
        while let Some(id) = todo.pop() {
            if needed.insert(id) {
                todo.extend(&self.local_const_decls[&id].needs);
            }
        }
        let mut body: Block = needed
            .iter()
            .map(|id| &self.local_const_decls[id])
            .map(|c| (Stmt::Const { ty: c.ty.clone(), name: c.name.clone(), value: c.value.clone() }, c.name.1.clone()))
            .collect();
        let any = TypeExpr::Named { name: ANY_NUMBER.to_string(), mark: Mode::Read, legacy: None };
        body.push((Stmt::Const { ty: (any, e.1.clone()), name: (LENGTH_FN.to_string(), e.1.clone()), value: e.clone() }, e.1.clone()));
        // The small program leaves out what the standard library has for operators, `foreach`
        // and the like. When that is missing (or the value has a mistake), it is checked
        // again with the whole library, and only that one says what is wrong.
        let parts = [false, true].map(|all_std| (self.source, body.clone(), all_std));

        let outer = known(|k| {
            k.now.push((key.clone(), e.1.clone()));
            std::mem::take(&mut k.open_types)
        });
        let shared = KNOWN.with_borrow(|k| k.clone());
        let name = match &e.0 {
            Expr::Var(n) => Some(n.as_str()),
            _ => None,
        };
        let found = std::thread::scope(|s| {
            // (A thread of its own: the checker keeps its tables of types per thread.)
            let run = move || {
                KNOWN.set(shared);
                let [small, whole] = parts.map(|(p, body, all_std)| move || run_part(part_of(p, body, &e.1, all_std), name));
                small().or_else(|_| whole())
            };
            let t = std::thread::Builder::new().stack_size(crate::INTERPRETER_STACK).spawn_scoped(s, run).expect("a thread for the length");
            t.join().unwrap_or_else(|_| Err(vec![Diag::new(e.1.clone(), "the length of this array cannot be computed")]))
        });
        known(|k| {
            k.now.pop();
            k.open_types = outer;
            k.done.insert(key, found.clone());
        });
        self.length_found(found)
    }

    fn length_found(&mut self, found: Result<Option<i128>, Vec<Diag>>) -> Length {
        match found {
            Ok(Some(n)) => Length::Number(n),
            Ok(None) => Length::Other,
            Err(diags) => {
                self.errors.extend(diags);
                Length::Failed
            }
        }
    }

    /// Notes the value of a length for `write_lengths`.
    pub(super) fn note_length(&mut self, span: &Span, text: &str, n: i128) {
        self.lengths.insert(place_key(span, text), n);
    }

    pub(super) fn note_count(&mut self, c: &Spanned<Expr>, n: i128) {
        self.lengths.insert(expr_key(c), n);
    }

    /// The last `const` of `LENGTH_FN`.
    pub(super) fn check_length_value(&mut self, value: &Spanned<Expr>) {
        let errors = self.errors.len();
        let prev = self.const_ctx.replace("the length of an array");
        let t = self.check_expr(value, None, Ctx::Read);
        self.const_ctx = prev;
        self.take_origins();
        if !t.is_unknown() && !t.base.is_int() {
            self.err(&value.1, format!("{NOT_A_NUMBER}, but this is `{}`", t.base));
        }
        let mut problem = None;
        self.const_walk(value, &mut Vec::new(), &mut problem);
        if let Some((span, label, extra)) = problem.filter(|_| self.errors.len() == errors) {
            let d = self.err(&span, "the length of an array must be known when the program is compiled").label(label);
            if !extra.is_empty() {
                d.help(extra);
            }
        }
    }
}

/// `[0; f()]` inside `f`: `around` are the lengths being computed, from this one in.
fn needs_itself(at: &Span, around: &[(String, Span)]) -> Diag {
    let mut d = Diag::new(at.clone(), "the length of this array depends on itself");
    d.label("this length is needed to compute it");
    for (_, s) in around.iter().filter(|(_, s)| s != at) {
        d.note(s.clone(), "it is being computed for this length");
    }
    d.help("a `const fn` that gives a length cannot use an array of that length; compute it from other values");
    d
}

/// Checks and runs a small program; `None` when the value is no whole number.
fn run_part(part: Program, name: Option<&str>) -> Result<Option<i128>, Vec<Diag>> {
    let mut built = Names::default();
    for f in part.funcs.iter().chain(part.impls.iter().flat_map(|i| i.methods.iter().map(|m| &m.func))) {
        walk_block(&mut built, &mut f.body.clone());
    }
    let holds = holds(&part);
    let (program, mut info) = match check(part) {
        Ok(x) => x,
        // (a constant of another type: said where its name is)
        Err(diags) if name.is_some() && diags.iter().any(|d| d.msg.starts_with(NOT_A_NUMBER)) => return Ok(None),
        Err(diags) => return Err(diags),
    };
    let (open, around) = known(|k| (k.open_types.clone(), k.now.clone()));
    if !open.is_empty() {
        let mut seen = HashSet::default();
        let mut todo: Vec<&String> = built.built.iter().collect();
        while let Some(t) = todo.pop() {
            if open.contains(t) {
                let at = &around[around.len() - 1].1;
                let mut d = needs_itself(at, &around);
                d.label(format!("computing it needs a `{}`, which has a field of this length", crate::same_names::short(t)));
                return Err(vec![d]);
            }
            if seen.insert(t) {
                todo.extend(holds.get(t).into_iter().flatten());
            }
        }
    }
    let program = crate::capture_parts::split(program, &mut info);
    crate::interp::length_value(&program, &info).map_err(|(d, at)| {
        let mut e = d.clone();
        let msg = d.msg.trim_start_matches("panic: ");
        e.msg = match name {
            Some(n) => format!("the value of `{}` cannot be computed: {msg}", crate::same_names::plain(n)),
            None => format!("the length of the array cannot be computed: {msg}"),
        };
        if d.span.start < at.start || d.span.end > at.end {
            e.note(at, "it is needed for this length");
        }
        vec![e]
    })
}

/// The types in the fields of every struct and enum.
fn holds(p: &Program) -> HashMap<String, Vec<String>> {
    let of = |types: Vec<&Spanned<TypeExpr>>| {
        let mut names = Names::default();
        types.into_iter().for_each(|t| walk_ty(&mut names, &mut t.clone()));
        names.names.into_iter().collect::<Vec<_>>()
    };
    let structs = p.structs.iter().map(|s| (s.name.0.clone(), of(s.fields.iter().map(|f| &f.ty).collect())));
    let enums = p.enums.iter().map(|e| (e.name.0.clone(), of(e.variants.iter().flat_map(|v| data_types(&v.data)).collect())));
    structs.chain(enums).collect()
}

fn data_types(d: &VariantData) -> Vec<&Spanned<TypeExpr>> {
    match d {
        VariantData::None => Vec::new(),
        VariantData::Tuple(ts) => ts.iter().collect(),
        VariantData::Named(fs) => fs.iter().map(|f| &f.ty).collect(),
    }
}

/// The names that code uses.
#[derive(Default)]
struct Names {
    /// Of functions, globals, types and traits, with the part before the last `::` too.
    names: HashSet<String>,
    /// Of methods, without what tells apart methods of one name.
    methods: HashSet<String>,
    /// It asks whether a type has a trait, so all of them have to be there.
    asks: bool,
    /// Of types it makes values of or asks for the size of.
    built: HashSet<String>,
}

/// The name of a method as it is written.
fn plain_method(n: &str) -> &str {
    let n = crate::ast::base_method_name(n);
    n.split(crate::same_names::SAME_MARK).next().unwrap_or(n)
}

impl Names {
    fn of(e: &Spanned<Expr>) -> Names {
        let mut names = Names::default();
        walk_expr(&mut names, &mut e.clone());
        names
    }

    fn add(&mut self, n: &str) {
        if let Some((of, _)) = n.rsplit_once("::") {
            self.names.insert(of.to_string());
        }
        self.names.insert(n.to_string());
    }

    fn method(&mut self, n: &str) {
        self.methods.insert(plain_method(n).to_string());
    }

    fn types_built(&mut self, types: &[Spanned<TypeExpr>]) {
        let mut in_types = Names::default();
        types.iter().for_each(|t| walk_ty(&mut in_types, &mut t.clone()));
        self.built.extend(in_types.names);
    }

    fn wheres(&mut self, wheres: &[WhereClause]) {
        for w in wheres {
            w.traits.iter().for_each(|t| self.add(&t.0));
            w.trait_args.iter().flatten().chain(w.assoc.iter().flatten().map(|a| &a.1)).for_each(|t| walk_ty(self, &mut t.clone()));
        }
    }

    fn generics(&mut self, generics: &[GenericParam]) {
        generics.iter().filter_map(|g| g.default.as_ref()).for_each(|t| walk_ty(self, &mut t.clone()));
    }

    fn func(&mut self, f: &mut Func) {
        self.wheres(&f.wheres);
        walk_func(self, f);
    }
}

impl Rewrite for Names {
    fn expr(&mut self, e: &mut Spanned<Expr>) {
        match &e.0 {
            Expr::Var(n) => self.add(n),
            Expr::Cast { ty, .. } => self.add(&ty.0),
            Expr::HasTrait(w) => {
                self.asks = true;
                self.add(&w.param.0);
                self.wheres(std::slice::from_ref(w));
            }
            Expr::GenericFn { name, targs } => {
                self.add(&name.0);
                self.types_built(targs);
            }
            Expr::StructLit { name, targs, .. } => {
                self.add(&name.0);
                self.built.insert(name.0.clone());
                self.types_built(targs);
            }
            Expr::Path { ty, targs, name, fn_targs } => {
                self.add(&ty.0);
                self.method(&name.0);
                self.types_built(targs);
                self.types_built(fn_targs);
            }
            Expr::Variant { ty, targs, variant, fn_targs, args } => {
                self.add(&ty.0);
                self.method(&variant.0);
                if !matches!(args, VariantArgs::None) {
                    self.built.insert(ty.0.clone());
                }
                self.types_built(targs);
                self.types_built(fn_targs);
            }
            Expr::MethodCall { method, targs, of, .. } => {
                self.method(&method.0);
                self.types_built(targs);
                if let Some(of) = of {
                    self.add(&of.name.0);
                }
            }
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

/// A trait of the language: operators, `foreach`, `Copy`...
fn is_core(name: &str) -> bool {
    name.starts_with("std::core::")
}

/// Whether the function can run when compiling: a `const fn`, or a method that the
/// language itself calls (an operator). Writing text is never a part of a length.
pub(super) fn runs_in_part(f: &Func, of_trait: Option<&str>) -> bool {
    let writes = || f.params.iter().any(|p| matches!(&p.ty.0, TypeExpr::Named { name, .. } if name == "Writer"));
    f.is_const || of_trait.is_some_and(is_core) && !writes()
}

/// The function without what never runs when compiling: only its header stays, to
/// explain why it cannot be called.
fn trimmed(f: &Func, of_trait: Option<&str>) -> Func {
    if runs_in_part(f, of_trait) {
        return Func { test: None, ..f.clone() };
    }
    Func { test: None, contracts: Default::default(), checks: Vec::new(), body: Vec::new(), ..f.clone() }
}

/// The program that computes the last `const` of `body`: what the value uses, and the
/// traits of the language (`std::core`). With `all_std` the whole standard library.
fn part_of(p: &Program, body: Block, at: &Span, all_std: bool) -> Program {
    let always = |n: &str| all_std && n.starts_with("std::");
    let mut names = Names::default();
    walk_block(&mut names, &mut body.clone());
    let mut out = Program {
        aliases: Vec::new(),
        structs: Vec::new(),
        enums: Vec::new(),
        impls: Vec::new(),
        traits: Vec::new(),
        funcs: Vec::new(),
        globals: Vec::new(),
        global_asm: Vec::new(),
        warnings: Vec::new(),
        open_uses: Default::default(),
        asks_sizes: p.asks_sizes,
        asks_traits: p.asks_traits.clone(),
        vis: Visibility { library: true, ..p.vis.clone() },
        lifetimes: p.lifetimes.clone(),
        same_names: p.same_names.clone(),
        consts: p.consts.clone(),
    };
    let types: HashSet<&str> = p.structs.iter().map(|s| s.name.0.as_str()).chain(p.enums.iter().map(|e| e.name.0.as_str())).collect();
    // Which items are taken already; a taken item can need others. (A trait with defaults
    // for its parameters is declared twice under one name.)
    let mut taken = vec![false; p.aliases.len() + p.structs.len() + p.enums.len() + p.traits.len() + p.funcs.len() + p.globals.len()];
    let mut methods: Vec<Vec<bool>> = p.impls.iter().map(|i| vec![false; i.methods.len()]).collect();
    let mut impls = vec![false; p.impls.len()];
    loop {
        let mut more = false;
        let mut i = 0;
        let mut take = |names: &Names, n: &str, builtin: bool| {
            i += 1;
            let new = !taken[i - 1] && (builtin || always(n) || names.names.contains(n));
            taken[i - 1] |= new;
            more |= new;
            new
        };
        for a in &p.aliases {
            if take(&names, &a.name.0, false) {
                walk_ty(&mut names, &mut a.target.clone());
            }
        }
        for s in &p.structs {
            if take(&names, &s.name.0, false) {
                names.generics(&s.generics);
                names.wheres(&s.wheres);
                s.fields.iter().for_each(|f| walk_ty(&mut names, &mut f.ty.clone()));
            }
        }
        for e in &p.enums {
            if take(&names, &e.name.0, e.name.1.is_empty()) {
                names.generics(&e.generics);
                names.wheres(&e.wheres);
                e.variants.iter().flat_map(|v| data_types(&v.data)).for_each(|t| walk_ty(&mut names, &mut t.clone()));
            }
        }
        for t in &p.traits {
            let called = t.methods.iter().any(|m| names.methods.contains(plain_method(&m.func.name.0)));
            if take(&names, &t.name.0, called || is_core(&t.name.0)) {
                names.generics(&t.generics);
                names.wheres(&t.assoc_bounds);
                t.supers.iter().for_each(|s| names.add(&s.0));
                t.methods.iter().for_each(|m| names.func(&mut trimmed(&m.func, Some(&t.name.0))));
            }
        }
        for f in &p.funcs {
            if take(&names, &f.name.0, false) {
                names.func(&mut trimmed(f, None));
            }
        }
        for g in &p.globals {
            if take(&names, &g.name.0, false) {
                g.ty.iter().for_each(|t| walk_ty(&mut names, &mut t.clone()));
                g.value.iter().for_each(|v| walk_expr(&mut names, &mut v.clone()));
            }
        }
        for (i, imp) in p.impls.iter().enumerate() {
            let tr = imp.trait_name.as_ref().map(|t| t.0.as_str());
            let has = |n: &str| always(n) || is_core(n) && !types.contains(n) || names.names.contains(n);
            if !(has(&imp.target.0) || !types.contains(imp.target.0.as_str())) || !tr.is_none_or(has) {
                continue;
            }
            let in_std = p.vis.module_at(imp.target.1.start).is_some_and(|m| m.0.starts_with("std::"));
            let std_impl = all_std && in_std;
            // (most lengths only count with numbers)
            let called = || imp.methods.iter().any(|m| names.methods.contains(plain_method(&m.func.name.0)));
            if in_std && !all_std && tr.is_some() && !imp.methods.is_empty() && !called() {
                continue;
            }
            for (k, m) in imp.methods.iter().enumerate() {
                if !methods[i][k] && (std_impl || tr.is_some() || names.methods.contains(plain_method(&m.func.name.0))) {
                    methods[i][k] = true;
                    more = true;
                    names.func(&mut trimmed(&m.func, tr));
                }
            }
            if !impls[i] {
                impls[i] = true;
                more = true;
                names.generics(&imp.generics);
                names.wheres(&imp.wheres);
                let types = imp.trait_args.iter().chain(&imp.target_args).chain(&imp.target_tuple).chain(imp.assoc.iter().map(|a| &a.1));
                types.for_each(|t| walk_ty(&mut names, &mut t.clone()));
            }
        }
        if !more {
            break;
        }
    }
    if names.asks && !all_std {
        return part_of(p, body, at, true);
    }
    let mut taken = taken.into_iter();
    let mut is_taken = || taken.next().unwrap_or(false);
    out.aliases.extend(p.aliases.iter().filter(|_| is_taken()).cloned());
    out.structs.extend(p.structs.iter().filter(|_| is_taken()).cloned());
    out.enums.extend(p.enums.iter().filter(|_| is_taken()).cloned());
    out.traits.extend(p.traits.iter().filter(|_| is_taken()).map(|t| TraitDecl {
        methods: t.methods.iter().map(|m| Method { func: trimmed(&m.func, Some(&t.name.0)), ..m.clone() }).collect(),
        ..t.clone()
    }));
    out.funcs.extend(p.funcs.iter().filter(|_| is_taken()).map(|f| trimmed(f, None)));
    out.globals.extend(p.globals.iter().filter(|_| is_taken()).cloned());
    for (i, imp) in p.impls.iter().enumerate().filter(|(i, _)| impls[*i]) {
        let tr = imp.trait_name.as_ref().map(|t| t.0.as_str());
        let kept = imp.methods.iter().zip(&methods[i]).filter(|x| *x.1).map(|(m, _)| Method { func: trimmed(&m.func, tr), ..m.clone() }).collect();
        out.impls.push(ImplBlock { methods: kept, ..imp.clone() });
    }
    out.funcs.push(Func {
        is_const: true,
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
        ret: (TypeExpr::Named { name: "void".to_string(), mark: Mode::Read, legacy: None }, at.clone()),
        name: (LENGTH_FN.to_string(), at.clone()),
        this_lt: None,
        this_amp: false,
        generics: Vec::new(),
        params: Vec::new(),
        wheres: Vec::new(),
        contracts: Default::default(),
        trusted: None,
        checks: Vec::new(),
        body,
        by_move: false,
    });
    out
}

/// Puts the computed lengths into the program as numbers.
pub(super) fn write_lengths(p: &mut Program, lengths: &HashMap<String, i128>) {
    if !lengths.is_empty() {
        crate::assoc_consts::walk_all(&mut Write(lengths), p);
    }
}

struct Write<'a>(&'a HashMap<String, i128>);

impl Write<'_> {
    /// `List<u8, MAX>`, `List<u8, { MAX * 2 }>`
    fn args(&self, args: &mut [Spanned<TypeExpr>]) {
        for a in args {
            let key = match &a.0 {
                TypeExpr::Named { name, .. } => place_key(&a.1, name),
                TypeExpr::Value { calc, .. } => expr_key(calc),
                _ => continue,
            };
            if let Some(n) = self.0.get(&key) {
                a.0 = TypeExpr::Named { name: n.to_string(), mark: Mode::Read, legacy: None };
            }
        }
    }
}

impl Rewrite for Write<'_> {
    fn expr(&mut self, e: &mut Spanned<Expr>) {
        match &mut e.0 {
            Expr::GenericFn { targs, .. } | Expr::StructLit { targs, .. } | Expr::MethodCall { targs, .. } => self.args(targs),
            Expr::Path { targs, fn_targs, .. } | Expr::Variant { targs, fn_targs, .. } => {
                self.args(targs);
                self.args(fn_targs);
            }
            _ => {}
        }
        if let Expr::ArrayRepeat { counts, .. } = &mut e.0 {
            for c in counts.iter_mut().filter(|c| !matches!(c.0, Expr::Int(_))) {
                if let Some(n) = self.0.get(&expr_key(c)) {
                    c.0 = Expr::Int(n.to_string());
                }
            }
        }
    }

    fn ty(&mut self, t: &mut Spanned<TypeExpr>) {
        match &mut t.0 {
            TypeExpr::Array { len: Some((text, span)), calc, .. } => {
                let key = calc.as_ref().map_or_else(|| place_key(span, text), |c| expr_key(c));
                if let Some(n) = self.0.get(&key) {
                    *text = n.to_string();
                    *calc = None;
                }
            }
            TypeExpr::Generic { args, .. } => self.args(args),
            _ => {}
        }
    }
}

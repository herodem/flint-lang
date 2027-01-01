//! Lifetimes written on types: `&'a Player`, `string<'a>`, `Pair<'a, 'b>`. The names on
//! the fields of a struct with several of them (`struct Pair<'a, 'b> { string<'a> first;
//! string<'b> second; }`) keep apart what its parts borrow: every borrow such a value
//! holds is marked with the lifetime it belongs to (`Lt`), so `p.first` borrows only what
//! `'a` stands for. A type with one lifetime needs no marks: all it holds belongs to it.

use crate::tables::{HashMap, HashSet};

use super::borrow_parts::place_root;
use super::*;
use crate::ast::LtNote;

/// Which lifetime of the type of a value a borrow in it belongs to: its number in the
/// declaration (`'b` of `Pair<'a, 'b>` is 1); `None` when that is not known or the type
/// has only one.
pub(super) type Lt = Option<u8>;

/// The lifetimes written in one type.
#[derive(Debug, Clone, Default)]
pub(super) struct LtUse {
    /// `'a` of `&'a Player`: the borrow itself.
    outer: Vec<String>,
    /// `<'a, 'b>` of the types with several, in the order they are declared.
    multi: Vec<Vec<String>>,
    /// All others (`string<'a>`, `Token<'a>`, `Option<&'a Player>`).
    single: Vec<String>,
    /// For a type parameter (`own D d`): the traits with lifetimes it has
    /// (`where D : Deserializer<'de>`).
    bound: Vec<TraitLts>,
}

/// A trait and the lifetimes written behind it.
pub(super) type TraitLts = (String, Vec<String>);

impl LtUse {
    pub(super) fn is_empty(&self) -> bool {
        self.outer.is_empty() && self.multi.is_empty() && self.single.is_empty()
    }

    pub(super) fn names(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for n in self.outer.iter().chain(self.multi.iter().flatten()).chain(&self.single) {
            if !out.contains(n) {
                out.push(n.clone());
            }
        }
        out
    }

    /// The lifetimes that something marked `lt` in a value of this type may belong to
    /// (without that of the borrow of the value itself).
    fn of_mark(&self, lt: Lt) -> Vec<String> {
        let of_multi = self.multi.iter().flat_map(|m| match lt {
            Some(k) => m.get(k as usize).into_iter().collect::<Vec<_>>(),
            None => m.iter().collect(),
        });
        let mut out: Vec<String> = Vec::new();
        for n in of_multi.chain(&self.single) {
            if !out.contains(n) {
                out.push(n.clone());
            }
        }
        out
    }

    /// The mark of something with one of the lifetimes `names` in a value of this type.
    fn mark_of(&self, names: &[String]) -> Lt {
        let mut at: Vec<usize> = self.multi.iter().flat_map(|m| m.iter().enumerate().filter(|(_, n)| names.contains(n)).map(|(k, _)| k)).collect();
        at.sort();
        at.dedup();
        match at[..] {
            [k] if !self.single.iter().any(|n| names.contains(n)) => Some(k as u8),
            _ => None,
        }
    }
}

/// What the result of a function with lifetimes written on it borrows.
#[derive(Debug, Clone)]
pub(super) struct Tie {
    /// The parameters with a lifetime of the result (bits as in `Origin::Param`).
    pub(super) mask: u64,
    /// Those of them whose borrow itself has it (`&'a Player p`), not only what they hold.
    pub(super) outer: u64,
    /// A lifetime of the result is one of the struct's fields (`Option<string<'src>>
    /// fn next(mut this)` of `struct Lexer { string<'src> text; }`): the result borrows
    /// what `this` holds, not `this` itself.
    pub(super) this_contents: bool,
    /// The lifetimes of the result.
    pub(super) names: Vec<String>,
    /// The parameters of a type that the type of the result comes from (`own V visitor`
    /// with a result `V::Value`): the result may also hold what they hold.
    pub(super) shared: u64,
    /// The lifetimes of the struct the method belongs to, in the order of its declaration.
    own: Vec<String>,
    /// The lifetimes of the parameters and of the result.
    params: Vec<LtUse>,
    ret: LtUse,
}

/// The lifetimes the structs and enums declare and use.
#[derive(Default)]
pub(super) struct LtDecls {
    /// Of every struct and enum with a lifetime written on its data, in order.
    pub(super) of: HashMap<String, Vec<String>>,
    /// Some type has several.
    several: bool,
    /// Of every trait that declares some (`trait Deserialize<'de>`).
    traits: HashMap<String, Vec<String>>,
    /// The type parameters and the names of a trait (`Self`, `Value`) in signatures, by
    /// their places, whose traits have lifetimes.
    bounds: HashMap<(usize, usize), Vec<TraitLts>>,
    /// For a type and a trait with lifetimes it has: each lifetime of the type as the
    /// trait names it (`None`: the trait does not know it).
    impls: HashMap<(String, String), Vec<Option<String>>>,
    /// The lifetimes on each field, for the types with several (`Pair.first`,
    /// `Either.Left.0`).
    fields: HashMap<(String, String), LtUse>,
}

/// A bit of `Origin::Param` for what a parameter holds with one of the lifetimes of its type.
#[derive(Debug, Clone)]
pub(super) struct Slot {
    param: u64,
    lt: u8,
    bit: u64,
}

impl Tie {
    /// The lifetimes of the result that are of the type the method belongs to.
    pub(super) fn own_names(&self) -> Vec<String> {
        self.own.iter().filter(|n| self.names.contains(n)).cloned().collect()
    }

    pub(super) fn own(&self) -> &[String] {
        &self.own
    }
}

/// The variable of `a.b.c`, also through borrows (`(*a.b).c`).
fn field_way(e: &Expr) -> Option<&str> {
    match e {
        Expr::Var(n) => Some(n),
        Expr::Field { base: x, .. } | Expr::Deref(x) => field_way(&x.0),
        _ => None,
    }
}

fn marked(o: Origin, lt: Lt) -> Origin {
    match o {
        Origin::Local { target, part, mutable, span, reborrow, .. } => Origin::Local { target, part, mutable, span, reborrow, lt },
        Origin::Param(bits, _) => Origin::Param(bits, lt),
        o => o,
    }
}

fn mark(o: &Origin) -> Lt {
    match o {
        Origin::Local { lt, .. } | Origin::Param(_, lt) => *lt,
        Origin::Temp(_) => None,
    }
}

/// How a type is named where its lifetimes are written, with its data types.
struct Decl<'a> {
    name: &'a Spanned<String>,
    lts: &'a [Spanned<String>],
    generics: &'a [GenericParam],
    data: Vec<(String, &'a Spanned<TypeExpr>)>,
    word: &'static str,
}

fn decls(program: &Program) -> Vec<Decl<'_>> {
    let mut out: Vec<Decl> = program
        .structs
        .iter()
        .map(|s| Decl { name: &s.name, lts: &s.lts, generics: &s.generics, data: s.fields.iter().map(|f| (f.name.0.clone(), &f.ty)).collect(), word: "struct" })
        .collect();
    for e in &program.enums {
        let mut data = Vec::new();
        for v in &e.variants {
            match &v.data {
                VariantData::None => {}
                VariantData::Tuple(ts) => data.extend(ts.iter().enumerate().map(|(i, t)| (format!("{}.{i}", v.name.0), t))),
                VariantData::Named(fs) => data.extend(fs.iter().map(|f| (format!("{}.{}", v.name.0, f.name.0), &f.ty))),
            }
        }
        out.push(Decl { name: &e.name, lts: &e.lts, generics: &e.generics, data, word: "enum" });
    }
    out
}

impl Checker<'_> {
    /// Whether the program writes no lifetimes at all.
    pub(super) fn no_lifetimes(&self) -> bool {
        self.lifetimes.is_empty() && self.lt_decls.traits.is_empty()
    }

    /// The lifetimes written in `t`.
    pub(super) fn lt_use(&self, t: &Spanned<TypeExpr>) -> LtUse {
        let mut out = LtUse::default();
        self.lt_use_into(t, true, &mut out);
        out
    }

    fn lt_use_into(&self, t: &Spanned<TypeExpr>, top: bool, out: &mut LtUse) {
        if let Some(b) = self.lt_decls.bounds.get(&(t.1.start, t.1.end)) {
            out.single.extend(b.iter().flat_map(|(_, l)| l.iter().cloned()));
            if top {
                out.bound = b.clone();
            }
        }
        if let Some(l) = self.lifetimes.get(&(t.1.start, t.1.end)) {
            let names = l.names.iter().map(|n| n.0.clone());
            if l.on.is_none() && top {
                out.outer.extend(names);
            } else if l.names.len() > 1 {
                out.multi.push(names.collect());
            } else {
                out.single.extend(names);
            }
        }
        match &t.0 {
            TypeExpr::Named { .. } | TypeExpr::Func { .. } | TypeExpr::Value { .. } => {}
            TypeExpr::Tuple { elems: ts, .. } | TypeExpr::Generic { args: ts, .. } => ts.iter().for_each(|e| self.lt_use_into(e, false, out)),
            TypeExpr::Array { elem, .. } | TypeExpr::Ptr { elem, .. } | TypeExpr::Lifetime { inner: elem, .. } => self.lt_use_into(elem, false, out),
        }
    }

    /// The lifetimes written in a type, with their places.
    pub(super) fn lts_of(&self, t: &Spanned<TypeExpr>) -> Vec<Spanned<String>> {
        let mut out = Vec::new();
        self.lts_into(t, &mut out);
        out
    }

    fn lts_into(&self, t: &Spanned<TypeExpr>, out: &mut Vec<Spanned<String>>) {
        if let Some(l) = self.lifetimes.get(&(t.1.start, t.1.end)) {
            out.extend(l.names.iter().cloned());
        }
        match &t.0 {
            TypeExpr::Named { .. } | TypeExpr::Func { .. } | TypeExpr::Value { .. } => {}
            TypeExpr::Tuple { elems: ts, .. } | TypeExpr::Generic { args: ts, .. } => ts.iter().for_each(|e| self.lts_into(e, out)),
            TypeExpr::Array { elem, .. } | TypeExpr::Ptr { elem, .. } | TypeExpr::Lifetime { inner: elem, .. } => self.lts_into(elem, out),
        }
    }

    /// The lifetimes that stand together with others of the same type (`Pair<'a, 'b>`) in `t`.
    pub(super) fn lts_beside(&self, t: &Spanned<TypeExpr>) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for n in self.lts_of(t) {
            let near = self.lifetimes.values().filter(|l| l.on.is_some() && l.names.len() > 1).any(|l| l.names.iter().any(|m| m.1 == n.1));
            if near {
                out.push(n.0);
            }
        }
        out
    }

    /// `'static N fn get()`: the result borrows something of the whole program.
    pub(super) fn lives_static(&self, t: &Spanned<TypeExpr>) -> bool {
        self.lts_of(t).iter().any(|n| n.0 == "static")
    }

    // ----- declarations ----------------------------------------------------

    /// Collects the lifetimes of all structs and enums and checks the lifetimes written on
    /// every type of the program: each stands on a type that has it.
    pub(super) fn collect_lt_decls(&mut self, program: &Program) {
        let decls = decls(program);
        // How many lifetimes each type has. One that names none but borrows has one.
        let mut count: HashMap<String, usize> = HashMap::default();
        for d in &decls {
            let mut names: Vec<String> = d.lts.iter().map(|n| n.0.clone()).collect();
            let used: Vec<Spanned<String>> = d.data.iter().flat_map(|(_, t)| self.lts_of(t)).filter(|n| n.0 != "static").collect();
            let own: String = d.name.0.rsplit("::").next().unwrap_or(&d.name.0).to_string();
            if d.lts.is_empty() {
                for n in &used {
                    if !names.contains(&n.0) {
                        names.push(n.0.clone());
                    }
                }
                if names.len() > 1 {
                    let list = names.iter().map(|n| format!("'{n}")).chain(d.generics.iter().map(|g| g.name.0.clone())).collect::<Vec<_>>().join(", ");
                    self.err(&d.name.1, format!("the {} `{own}` has several lifetimes, so it must declare them", d.word))
                        .label("their order here is the order in which they are written later")
                        .help(format!("write `{} {own}<{list}> {{ ... }}`", d.word));
                }
            } else {
                for n in used.iter().filter(|n| !d.lts.iter().any(|l| l.0 == n.0)) {
                    self.err(&n.1, format!("the lifetime `'{}` is not declared", n.0))
                        .note(d.name.1.clone(), format!("`{own}` declares {}", d.lts.iter().map(|l| format!("`'{}`", l.0)).collect::<Vec<_>>().join(", ")))
                        .help(format!("add it behind the name (`{own}<'{}, ...>`), or use one of the declared lifetimes", n.0));
                }
                for l in d.lts.iter().filter(|l| !used.iter().any(|n| n.0 == l.0)) {
                    self.err(&l.1, format!("the lifetime `'{}` is declared but never used", l.0)).help("write it on a field that borrows, or remove it");
                }
            }
            if !names.is_empty() {
                count.insert(d.name.0.clone(), names.len());
                self.lt_decls.of.insert(d.name.0.clone(), names);
            }
        }
        loop {
            let more: Vec<String> = decls
                .iter()
                .filter(|d| !count.contains_key(&d.name.0) && d.data.iter().any(|(_, t)| borrows_as_written(&t.0, &count)))
                .map(|d| d.name.0.clone())
                .collect();
            if more.is_empty() {
                break;
            }
            count.extend(more.into_iter().map(|n| (n, 1)));
        }
        for d in &decls {
            let Some(names) = self.lt_decls.of.get(&d.name.0).filter(|n| n.len() > 1).cloned() else { continue };
            self.lt_decls.several = true;
            for (field, t) in &d.data {
                if let Some(at) = self.unnamed_borrow(t, &count) {
                    self.err(&at.1, format!("`{}` borrows, so its lifetime must be named", at.0))
                        .label("one of the lifetimes of the type")
                        .help(format!("`{}` has several lifetimes ({}); say which one this is", d.name.0.rsplit("::").next().unwrap_or(&d.name.0), names.iter().map(|n| format!("`'{n}`")).collect::<Vec<_>>().join(", ")));
                }
                let u = self.lt_use(t);
                self.lt_decls.fields.insert((d.name.0.clone(), field.clone()), u);
            }
        }
        let known: HashSet<&str> = decls.iter().map(|d| d.name.0.as_str()).collect();
        let mut notes: Vec<LtNote> = self.lifetimes.values().filter(|n| n.on.is_some()).cloned().collect();
        notes.sort_by_key(|n| n.names[0].1.start);
        for note in notes {
            let on = note.on.clone().unwrap_or_default();
            let (first, given) = (note.names[0].clone(), note.names.len());
            let has = match on.as_str() {
                "string" => 1,
                n if count.contains_key(n) => count[n],
                n if known.contains(n) || Type::from_name(n).is_some() || matches!(n, "Option" | "Result" | "void") => 0,
                // An alias, a type parameter or a type of a trait: what it stands for may borrow.
                _ => 1,
            };
            let short = on.rsplit("::").next().unwrap_or(&on).to_string();
            if has == given {
                continue;
            }
            self.lt_reported.insert((first.1.start, first.1.end));
            if has == 0 {
                let e = self.err(&first.1, format!("the lifetime `'{}` stands on `{short}`, which borrows nothing", first.0));
                if matches!(short.as_str(), "Option" | "Result" | "List" | "Box") {
                    e.help(format!("write it on the type inside that borrows: `{short}<string<'{0}>>`, `{short}<&'{0} Player>`", first.0));
                } else {
                    e.help(format!("a lifetime belongs behind `&` (`&'{0} {short}`) or on a type that holds a borrow (`string<'{0}>`); remove it here", first.0));
                }
            } else {
                let names = self.lt_decls.of.get(&on).cloned().unwrap_or_else(|| vec!["a".to_string()]);
                let form = names.iter().map(|n| format!("'{n}")).collect::<Vec<_>>().join(", ");
                self.err(&first.1, format!("`{short}` has {has} lifetime{}, but {given} {} written", if has == 1 { "" } else { "s" }, if given == 1 { "is" } else { "are" }))
                    .help(format!("write `{short}<{form}>` with your own names in this order"));
            }
        }
    }

    /// A type in `t` that borrows without a name of the lifetime.
    fn unnamed_borrow(&self, t: &Spanned<TypeExpr>, count: &HashMap<String, usize>) -> Option<Spanned<String>> {
        let named = self.lifetimes.contains_key(&(t.1.start, t.1.end));
        let here = |t: &Spanned<TypeExpr>| Some((t.0.to_string(), t.1.clone()));
        match &t.0 {
            TypeExpr::Named { name, .. } if !named && (name == "string" || count.contains_key(name)) => here(t),
            TypeExpr::Generic { name, .. } if !named && count.contains_key(name) => here(t),
            TypeExpr::Ptr { amp: true, .. } if !named => here(t),
            // (`&'a u8[]` borrows by its `&`)
            TypeExpr::Ptr { elem, .. } => match &elem.0 {
                TypeExpr::Array { elem, len: None, .. } => self.unnamed_borrow(elem, count),
                _ => self.unnamed_borrow(elem, count),
            },
            TypeExpr::Array { len: None, .. } => here(t),
            TypeExpr::Array { elem, .. } | TypeExpr::Lifetime { inner: elem, .. } => self.unnamed_borrow(elem, count),
            TypeExpr::Tuple { elems: ts, .. } | TypeExpr::Generic { args: ts, .. } => ts.iter().find_map(|t| self.unnamed_borrow(t, count)),
            TypeExpr::Named { .. } | TypeExpr::Func { .. } | TypeExpr::Value { .. } => None,
        }
    }

    // ----- traits with lifetimes -------------------------------------------

    /// Notes which type parameters have traits with lifetimes: in `own Result<T, Error> fn
    /// read<T>(string<'a> s) where T : Deserialize<'a>` a value of type `T` may borrow for
    /// `'a`, as if it were written on it.
    pub(super) fn collect_trait_lts(&mut self, program: &Program) {
        for t in program.traits.iter().filter(|t| !t.lts.is_empty()) {
            self.lt_decls.traits.insert(t.name.0.clone(), t.lts.iter().map(|l| l.0.clone()).collect());
        }
        // Associated types that borrow nothing (`type Error : Error, 'static;`).
        let mut plain: HashSet<(String, String)> = HashSet::default();
        for t in &program.traits {
            for b in t.assoc_bounds.iter().filter(|b| b.traits.iter().any(|x| x.0 == crate::types::STATIC)) {
                plain.insert((t.name.0.clone(), b.param.0.clone()));
            }
        }
        let mut wheres: Vec<&WhereClause> = Vec::new();
        let mut errors = Vec::new();
        let mut found = HashMap::default();
        // What each name of a type means in a signature: its traits, and whether it is a
        // type parameter (not `Self` or a type of the trait).
        type Env = HashMap<String, Vec<TraitLts>>;
        let add = |env: &mut Env, names: &[&GenericParam], ws: &[WhereClause]| {
            for g in names {
                env.entry(g.name.0.clone()).or_default();
            }
            for w in ws {
                if w.traits.iter().any(|x| x.0 == crate::types::STATIC) {
                    env.insert(w.param.0.clone(), Vec::new());
                    continue;
                }
                let of = w.traits.iter().zip(&w.lts).filter(|(_, l)| !l.is_empty()).map(|(t, l)| (t.0.clone(), l.iter().map(|n| n.0.clone()).collect()));
                env.entry(w.param.0.clone()).or_default().extend(of);
            }
        };
        let mut visit = |c: &Checker, env: &Env, params: &HashSet<String>, f: &Func| {
            fn walk<'t>(t: &'t Spanned<TypeExpr>, out: &mut Vec<(&'t str, &'t Span)>) {
                match &t.0 {
                    TypeExpr::Named { name, .. } => out.push((name, &t.1)),
                    TypeExpr::Generic { args: ts, .. } | TypeExpr::Tuple { elems: ts, .. } => ts.iter().for_each(|t| walk(t, out)),
                    TypeExpr::Array { elem, .. } | TypeExpr::Ptr { elem, .. } | TypeExpr::Lifetime { inner: elem, .. } => walk(elem, out),
                    TypeExpr::Func { .. } | TypeExpr::Value { .. } => {}
                }
            }
            let mut names = Vec::new();
            f.params.iter().map(|p| &p.ty).chain([&f.ret]).for_each(|t| walk(t, &mut names));
            for (n, at) in names {
                let key = (at.start, at.end);
                let written = c.lifetimes.get(&key).filter(|l| l.on.is_some());
                if let Some(l) = written {
                    if params.contains(n) || n == "Self" {
                        errors.push((n.to_string(), l.names[0].clone(), env.get(n).and_then(|b| b.first()).map(|b| b.0.clone())));
                    }
                    continue;
                }
                let (base, part) = match n.split_once("::") {
                    Some((b, p)) if env.contains_key(b) => (b, Some(p)),
                    _ => (n, None),
                };
                let of: Vec<TraitLts> = match (env.get(n), part) {
                    (Some(b), _) => b.clone(),
                    (None, Some(p)) => env[base].iter().filter(|(t, _)| !plain.contains(&(t.clone(), p.to_string()))).cloned().collect(),
                    (None, None) => continue,
                };
                if !of.is_empty() {
                    found.insert(key, of);
                }
            }
        };
        let names = |gs: &[GenericParam]| -> HashSet<String> { gs.iter().map(|g| g.name.0.clone()).collect() };
        for f in &program.funcs {
            wheres.extend(&f.wheres);
            let mut env = Env::default();
            add(&mut env, &f.generics.iter().collect::<Vec<_>>(), &f.wheres);
            visit(self, &env, &names(&f.generics), f);
        }
        for t in &program.traits {
            wheres.extend(&t.assoc_bounds);
            let mut env = Env::default();
            if !t.lts.is_empty() {
                let own: Vec<TraitLts> = vec![(t.name.0.clone(), t.lts.iter().map(|l| l.0.clone()).collect())];
                env.insert("Self".to_string(), own.clone());
                for a in t.assoc.iter().filter(|a| !plain.contains(&(t.name.0.clone(), a.0.clone()))) {
                    env.insert(a.0.clone(), own.clone());
                }
            }
            for m in &t.methods {
                wheres.extend(&m.func.wheres);
                let mut env = env.clone();
                add(&mut env, &m.func.generics.iter().collect::<Vec<_>>(), &m.func.wheres);
                visit(self, &env, &names(&m.func.generics), &m.func);
            }
        }
        for imp in &program.impls {
            wheres.extend(&imp.wheres);
            let mut env = Env::default();
            add(&mut env, &imp.generics.iter().collect::<Vec<_>>(), &imp.wheres);
            let own = self.impl_lts(imp);
            if !own.is_empty() {
                env.insert("Self".to_string(), vec![(String::new(), own)]);
            }
            for (n, t) in &imp.assoc {
                let lts: Vec<String> = self.lts_of(t).into_iter().map(|l| l.0).collect();
                if !lts.is_empty() {
                    env.insert(n.0.clone(), vec![(String::new(), lts)]);
                }
            }
            for m in &imp.methods {
                wheres.extend(&m.func.wheres);
                let mut env = env.clone();
                add(&mut env, &m.func.generics.iter().collect::<Vec<_>>(), &m.func.wheres);
                let mut params = names(&m.func.generics);
                params.extend(names(&imp.generics));
                visit(self, &env, &params, &m.func);
            }
        }
        self.lt_decls.bounds = found;
        for (n, l, tr) in errors {
            self.lt_reported.insert((l.1.start, l.1.end));
            let e = self.err(&l.1, format!("`{n}` is not one type, so it has no lifetimes of its own")).label("a lifetime of what?");
            match tr {
                Some(t) => e.help(format!("the lifetime of the trait says what its values borrow (`where {n} : {}<'{}>`); leave it out here", t.rsplit("::").next().unwrap_or(&t), l.0)),
                None if n == "Self" => e.help(format!("declare the lifetime on the trait, like in Rust: `trait Read<'{}> {{ ... }}`", l.0)),
                None => e.help(format!("write it on a trait of `{n}` that declares a lifetime, like in Rust: `where {n} : Read<'{}>`", l.0)),
            };
        }
        // `Deserializer<'de>`: the trait must have that many.
        let mut given: Vec<(&Spanned<String>, &Vec<Spanned<String>>)> = wheres.iter().flat_map(|w| w.traits.iter().zip(&w.lts)).collect();
        given.extend(program.impls.iter().filter_map(|i| i.trait_name.as_ref().map(|t| (t, &i.trait_lts))));
        for (t, lts) in given.into_iter().filter(|(_, l)| !l.is_empty()) {
            if !program.traits.iter().any(|x| x.name.0 == t.0) {
                continue; // (an unknown trait is reported elsewhere)
            }
            let decl = self.lt_decls.traits.get(&t.0).cloned().unwrap_or_default();
            if decl.len() == lts.len() || !self.lt_reported.insert((lts[0].1.start, lts[0].1.end)) {
                continue;
            }
            let short = t.0.rsplit("::").next().unwrap_or(&t.0).to_string();
            let e = self.err(&lts[0].1, format!("the trait `{short}` has {}, but {} {} written", if decl.is_empty() { "no lifetime".to_string() } else { format!("{} lifetime{}", decl.len(), if decl.len() == 1 { "" } else { "s" }) }, lts.len(), if lts.len() == 1 { "is" } else { "are" }));
            if decl.is_empty() {
                e.help(format!("leave it out, or declare it on the trait: `trait {short}<'{}> {{ ... }}`", lts[0].0));
            } else {
                e.help(format!("write `{short}<{}>` with your own names in this order", decl.iter().map(|n| format!("'{n}")).collect::<Vec<_>>().join(", ")));
            }
        }
        for imp in &program.impls {
            let Some(tr) = imp.trait_name.as_ref().filter(|t| self.lt_decls.traits.contains_key(&t.0)) else { continue };
            let own = self.impl_in_trait(imp, &tr.0);
            self.lt_decls.impls.insert((imp.target.0.clone(), tr.0.clone()), own);
        }
    }

    /// The lifetimes of the type of an `impl`, in the order of its declaration, as they are
    /// called there: `'x` in `impl Read<'x> for Reader<'x>`, else as the type calls them.
    pub(super) fn impl_lts(&self, imp: &ImplBlock) -> Vec<String> {
        if !imp.target_lts.is_empty() {
            return imp.target_lts.iter().map(|l| l.0.clone()).collect();
        }
        self.lt_decls.of.get(&imp.target.0).cloned().unwrap_or_default()
    }

    /// Those lifetimes as the trait `tr` calls them.
    fn impl_in_trait(&self, imp: &ImplBlock, tr: &str) -> Vec<Option<String>> {
        let decl = self.lt_decls.traits.get(tr).cloned().unwrap_or_default();
        let own = self.impl_lts(imp);
        if imp.trait_lts.is_empty() {
            // As in Rust, what the type holds has then nothing to do with the trait's lifetime.
            return vec![None; own.len().max(1)];
        }
        own.iter().map(|n| imp.trait_lts.iter().position(|l| l.0 == *n).and_then(|j| decl.get(j)).cloned()).collect()
    }

    /// The tie of a method of a trait for the type that has it with `imp`.
    pub(super) fn tie_in_impl(&self, imp: &ImplBlock, mut tie: Tie) -> Tie {
        let Some(tr) = imp.trait_name.as_ref().filter(|t| self.lt_decls.traits.contains_key(&t.0)) else { return tie };
        if tie.this_contents {
            tie.own = self.impl_in_trait(imp, &tr.0).into_iter().enumerate().map(|(k, n)| n.unwrap_or_else(|| format!("#{k}"))).collect();
            if tie.own.is_empty() {
                // (a type that shows no lifetime: all it holds may be meant)
                tie.own = self.lt_decls.traits[&tr.0].clone();
            }
        }
        tie
    }

    /// The impl of the trait of the default method `default` (`Trait::m`) for the type that
    /// got it as `method` (`Type::m`).
    pub(super) fn tie_of_default(&self, program: &Program, method: &str, default: &str, tie: Tie) -> Tie {
        let base = |n: &str| n.rsplit_once("::").map_or(String::new(), |x| x.0.to_string());
        let (t, tr) = (base(method), base(default));
        match program.impls.iter().find(|i| i.target.0 == t && i.trait_name.as_ref().is_some_and(|n| n.0 == tr)) {
            Some(imp) => self.tie_in_impl(imp, tie),
            None => tie,
        }
    }

    /// Whether what the value of type `t` holds for its lifetime `lt` (`None`: for any)
    /// is, or lies behind, a borrow for changing with that lifetime. It can be handed out
    /// only when the value itself is given away (Rust: no `&'a mut T` out of `&mut self`).
    pub(super) fn mut_for(&self, t: Type, lt: &str, own: &[String]) -> bool {
        match own.iter().position(|n| n == lt) {
            Some(k) => self.mut_at(t, k, &mut Vec::new()),
            None => keeps_mut_borrow(t),
        }
    }

    /// `mut_for` with the place `k` of the lifetime in the declaration of the type.
    fn mut_at(&self, t: Type, k: usize, seen: &mut Vec<(Type, usize)>) -> bool {
        if !keeps_mut_borrow(t) || seen.contains(&(t, k)) {
            return false;
        }
        seen.push((t, k));
        let Some((name, decl)) = self.type_decl_name(t).and_then(|n| Some((n, self.several_of(n)?))) else { return true };
        let Some(lt) = decl.get(k) else { return true };
        for ((_, f), u) in self.lt_decls.fields.iter().filter(|((o, _), u)| o == name && u.names().contains(lt)) {
            // (data of a variant: its type is not looked up)
            let Some(ft) = Some(f).filter(|f| !f.contains('.')).and_then(|f| self.member_of(t, &(f.clone(), 0..0))).map(|t| t.base) else { return true };
            let (inner, mutable) = ft.amp().unwrap_or((ft, false));
            let inside = match self.type_decl_name(inner).and_then(|n| self.several_of(n)) {
                Some(_) => u.multi.iter().any(|m| m.iter().enumerate().any(|(j, n)| n == lt && self.mut_at(inner, j, seen))),
                None => u.of_mark(None).contains(lt) && keeps_mut_borrow(inner),
            };
            if (mutable && u.outer.contains(lt)) || inside {
                return true;
            }
        }
        false
    }

    // ----- values with several lifetimes -----------------------------------

    /// The lifetimes of the type named `name`, when it has several.
    fn several_of(&self, name: &str) -> Option<&Vec<String>> {
        self.lt_decls.of.get(name).filter(|n| n.len() > 1)
    }

    fn type_decl_name(&self, t: Type) -> Option<&String> {
        match t {
            Type::Struct(id) => self.struct_names.get(&id),
            Type::Enum(id) => {
                let id = crate::types::enum_instance_of(id).map_or(id, |i| i.0);
                self.enums.get(&id).map(|e| &e.name)
            }
            _ => None,
        }
    }

    /// The most lifetimes a type in `t` has, when some has several; else 0.
    pub(super) fn lts_in(&self, t: Type) -> usize {
        if !self.lt_decls.several {
            return 0;
        }
        let most = std::cell::Cell::new(0);
        let count = |t: Type| {
            if let Some(n) = self.type_decl_name(t).and_then(|n| self.several_of(n)) {
                most.set(most.get().max(n.len()));
            }
            false
        };
        let t = t.amp().map_or(t, |a| a.0);
        holds_in(t, &mut Vec::new(), &count);
        most.get()
    }

    /// What a value holds, seen through the field `field` of the type `owner`: what other
    /// fields borrow is left out.
    pub(super) fn out_of_field(&self, owner: &str, field: &str, origins: Vec<Origin>) -> Vec<Origin> {
        self.out_of(owner, field, false, origins)
    }

    /// `out_of_field`; with `inside` only what the value holds that a field `&'a T` borrows,
    /// without the borrow itself.
    fn out_of(&self, owner: &str, field: &str, inside: bool, origins: Vec<Origin>) -> Vec<Origin> {
        let (Some(own), Some(u)) = (self.several_of(owner), self.lt_decls.fields.get(&(owner.to_string(), field.to_string()))) else { return origins };
        origins
            .into_iter()
            .filter_map(|o| {
                if u.is_empty() {
                    return Some(marked(o, None));
                }
                let names: Vec<String> = match mark(&o) {
                    Some(k) => own.get(k as usize).cloned().into_iter().collect(),
                    None => own.clone(),
                };
                let all = if inside { u.of_mark(None) } else { u.names() };
                let names: Vec<String> = names.into_iter().filter(|n| all.contains(n)).collect();
                (!names.is_empty()).then(|| marked(o, u.mark_of(&names)))
            })
            .collect()
    }

    /// `origins` of a value stored in the field `field` of the type `owner`, as what the
    /// whole value holds.
    pub(super) fn into_field(&self, owner: &str, field: &str, origins: Vec<Origin>) -> Vec<Origin> {
        let (Some(own), Some(u)) = (self.several_of(owner), self.lt_decls.fields.get(&(owner.to_string(), field.to_string()))) else { return origins };
        origins
            .into_iter()
            .map(|o| {
                let names = if mark(&o).is_some() && u.outer.is_empty() { u.of_mark(mark(&o)) } else { u.names() };
                let lt = match &names[..] {
                    [n] => own.iter().position(|x| x == n).map(|k| k as u8),
                    _ => None,
                };
                marked(o, lt)
            })
            .collect()
    }

    /// What a new value of the type `owner` holds in its field `field`, given as `x`.
    pub(super) fn carried_by_field(&self, owner: &str, field: &str, x: &Spanned<Expr>) -> Vec<Origin> {
        let held = self.carried(x);
        let (Some(own), Some(u)) = (self.several_of(owner), self.lt_decls.fields.get(&(owner.to_string(), field.to_string()))) else { return held };
        let Some((held, inside)) = Some(&u.outer).filter(|o| !o.is_empty()).and_then(|_| self.split_borrow(x, &held)) else { return self.into_field(owner, field, held) };
        let at = |names: Vec<String>| match &names[..] {
            [n] => own.iter().position(|x| x == n).map(|k| k as u8),
            _ => None,
        };
        let outer = at(u.outer.clone());
        let mut out: Vec<Origin> = held.into_iter().map(|o| marked(o, outer)).collect();
        out.extend(inside.into_iter().map(|o| {
            let lt = at(u.of_mark(mark(&o)));
            marked(o, lt)
        }));
        out
    }

    /// `&mut words` (or a place with such a borrow) for `&'r mut Words<'de>`, where `lent`
    /// is all it borrows: what the borrow of `words` itself lends (`'r`), and what `words`
    /// holds (`'de`). `None` when it is not known which is which.
    fn split_borrow(&self, e: &Spanned<Expr>, lent: &[Origin]) -> Option<(Vec<Origin>, Vec<Origin>)> {
        let place = strip_marker(e);
        if let Expr::AddrOf { inner, .. } = &place.0 {
            return Some((lent.to_vec(), self.held_inside(inner)));
        }
        field_way(&place.0).filter(|_| matches!(place.0, Expr::Field { .. }))?;
        let root = place_root(&place).and_then(|(n, _)| self.lookup(n))?;
        self.lt_steps(root, &self.part_of(&place)).filter(|s| !s.0.is_empty())?;
        let inside = self.held_inside(&place);
        let same = |a: &Origin, b: &Origin| match (a, b) {
            (Origin::Param(x, _), Origin::Param(y, _)) => x == y,
            (Origin::Local { target: x, .. }, Origin::Local { target: y, .. }) => x == y,
            _ => false,
        };
        let outer = lent.iter().filter(|o| !inside.iter().any(|i| same(o, i))).cloned().collect();
        Some((outer, inside))
    }

    /// The fields on the way from the variable `root` to its part `part`, those of types
    /// with several lifetimes, and whether the way goes on behind each; `None` when the way
    /// is not known.
    #[allow(clippy::type_complexity)]
    fn lt_steps(&self, root: usize, part: &[String]) -> Option<(Vec<(String, String, bool)>, Type)> {
        let mut t = self.vars[root].ty.base;
        let mut out = Vec::new();
        for (i, s) in part.iter().enumerate() {
            t = match s.as_str() {
                "*" => t.amp()?.0,
                "[]" => t.elem()?,
                f => {
                    while let Some((e, _)) = t.amp() {
                        t = e;
                    }
                    if let Some(n) = self.type_decl_name(t).filter(|n| self.several_of(n).is_some()) {
                        out.push((n.clone(), f.to_string(), i + 1 < part.len()));
                    }
                    self.member_of(t, &(f.to_string(), 0..0))?.base
                }
            };
        }
        Some((out, t))
    }

    /// What the variable `root` holds, seen through its part `part`.
    pub(super) fn out_of_part(&self, root: usize, part: &[String], origins: Vec<Origin>) -> Vec<Origin> {
        self.out_of_steps(root, part, false, origins)
    }

    /// `copied`: a value of a copy type is taken out, not borrowed there.
    fn out_of_steps(&self, root: usize, part: &[String], copied: bool, origins: Vec<Origin>) -> Vec<Origin> {
        if !self.lt_decls.several || part.is_empty() {
            return origins;
        }
        match self.lt_steps(root, part) {
            // A copy taken from behind a borrow (`this.words.text`) no longer needs that borrow.
            Some((steps, t)) => steps.iter().fold(origins, |o, (n, f, more)| self.out_of(n, f, copied && t.is_copy() && *more, o)),
            None => origins.into_iter().map(|o| marked(o, None)).collect(),
        }
    }

    /// `out_of_part` for a place as it is written (`p.first`).
    pub(super) fn out_of_place(&self, e: &Spanned<Expr>, origins: Vec<Origin>) -> Vec<Origin> {
        if !self.lt_decls.several {
            return origins;
        }
        let whole = |e: &Spanned<Expr>| -> bool {
            fn steps(e: &Expr) -> usize {
                match e {
                    Expr::Field { base, .. } | Expr::Index { base, .. } => steps(&base.0) + 1,
                    Expr::Deref(x) => steps(&x.0),
                    _ => 0,
                }
            }
            self.part_of(e).iter().filter(|s| *s != "*").count() == steps(&e.0)
        };
        let root = place_root(e).and_then(|(n, _)| self.lookup(n));
        match root {
            Some(root) if whole(e) => {
                let part = self.part_of(e);
                self.out_of_steps(root, &part, true, origins)
            }
            _ => origins.into_iter().map(|o| marked(o, None)).collect(),
        }
    }

    /// The variable that a copy `a.b.c` comes from, also through borrows in its fields.
    pub(super) fn copied_from(&self, e: &Spanned<Expr>) -> Option<usize> {
        if let Some(n) = pure_field_root(&e.0) {
            return self.lookup(n);
        }
        let id = self.lookup(field_way(&e.0)?)?;
        self.lt_steps(id, &self.part_of(e)).map(|_| id)
    }

    /// What the value holds that a call gets lent as `e` (`this.words.text()`, `f(this.words)`),
    /// without the borrows on the way to it.
    pub(super) fn held_inside(&self, e: &Spanned<Expr>) -> Vec<Origin> {
        let mut place = strip_marker(e);
        while let Expr::Deref(x) | Expr::MutOf(x) | Expr::Own(x) | Expr::AddrOf { inner: x, .. } = &place.0 {
            place = (**x).clone();
        }
        let steps = place_root(&place).filter(|_| self.lt_decls.several && field_way(&place.0).is_some()).and_then(|(n, _)| {
            let id = self.lookup(n)?;
            Some((n.to_string(), self.lt_steps(id, &self.part_of(&place))?.0))
        });
        match steps.filter(|(_, s)| !s.is_empty()) {
            Some((n, steps)) => {
                let all = self.held(&(Expr::Var(n), 0..0));
                steps.iter().fold(all, |o, (n, f, _)| self.out_of(n, f, true, o))
            }
            None => self.held(e),
        }
    }

    /// `origins` of a value stored in the place `e`, as what its variable holds.
    pub(super) fn into_place(&self, e: &Spanned<Expr>, origins: Vec<Origin>) -> Vec<Origin> {
        if !self.lt_decls.several {
            return origins;
        }
        let steps = place_root(e).and_then(|(n, _)| self.lookup(n)).and_then(|root| {
            let part = self.part_of(e);
            let t = self.expr_place(&e.0)?.ty.base;
            let mut end = self.vars[root].ty.base;
            for s in &part {
                end = match s.as_str() {
                    "*" => end.amp()?.0,
                    "[]" => end.elem()?,
                    f => self.member_of(end, &(f.to_string(), 0..0))?.base,
                };
            }
            // (a part behind an indexer or a wrapper is not known)
            if end != t && end.amp().map(|a| a.0) != Some(t) {
                return None;
            }
            Some(self.lt_steps(root, &part)?.0)
        });
        match steps {
            Some(steps) => steps.iter().rev().fold(origins, |o, (n, f, _)| self.into_field(n, f, o)),
            None => origins.into_iter().map(|o| marked(o, None)).collect(),
        }
    }

    /// Whether some type of the program has several lifetimes.
    pub(super) fn lts_known(&self) -> bool {
        self.lt_decls.several
    }

    /// `origins` of a value of type `t`: marks of other types say nothing about it.
    pub(super) fn marks_for(&self, t: Type, origins: Vec<Origin>) -> Vec<Origin> {
        if self.lt_decls.several && self.lts_in(t) == 0 {
            return origins.into_iter().map(|o| marked(o, None)).collect();
        }
        origins
    }

    // ----- parameters ------------------------------------------------------

    /// Gives the parameter `bit` of type `t` a bit for each lifetime of its type.
    pub(super) fn add_slots(&mut self, bit: u64, t: Type, params: usize) {
        for k in 0..self.lts_in(t) {
            let free = if k == 0 {
                Some(bit << 32)
            } else {
                let used = self.lt_slots.iter().filter(|s| s.lt > 0).count();
                (used + params + 33 < 64).then(|| 1u64 << (63 - used))
            };
            if let Some(b) = free {
                self.lt_slots.push(Slot { param: bit, lt: k as u8, bit: b });
            }
        }
    }

    /// All bits for what the parameters `low` hold.
    pub(super) fn contents_bits(&self, low: u64) -> u64 {
        let low = low & !CONTENTS_MASK;
        self.lt_slots.iter().filter(|s| s.param & low != 0).fold(low << 32, |m, s| m | s.bit)
    }

    /// The parameters whose contents are `bits`, with those named directly.
    pub(super) fn params_of(&self, bits: u64) -> u64 {
        let extra = self.lt_slots.iter().filter(|s| s.lt > 0).fold(0, |m, s| m | s.bit);
        self.lt_slots.iter().filter(|s| s.bit & bits != 0).fold((bits & !CONTENTS_MASK) | ((bits & CONTENTS_MASK & !extra) >> 32), |m, s| m | s.param)
    }

    /// `Origin::Param(bits)`, but of borrowed parameters only what they hold.
    pub(super) fn contents(&self, bits: u64, lt: Lt) -> Vec<Origin> {
        let low = bits & !CONTENTS_MASK;
        let mut rest = low << 32 | bits & CONTENTS_MASK;
        let mut out = Vec::new();
        for s in self.lt_slots.iter().filter(|s| s.param & low != 0 && lt.is_none()) {
            rest &= !(s.param << 32);
            out.push(Origin::Param(s.bit, Some(s.lt)));
        }
        if rest != 0 {
            out.push(Origin::Param(rest, lt));
        }
        out
    }

    // ----- signatures ------------------------------------------------------

    /// What the result of `f` borrows when its signature names lifetimes:
    /// the parameters with a lifetime of the result, or what `this` holds for
    /// a lifetime of the struct (`own_lts`).
    pub(super) fn tie_of(&self, f: &Func, own_lts: &[String], of_this: &[String]) -> Option<Tie> {
        let ret_use = self.lt_use(&f.ret);
        let ret = ret_use.names();
        if ret.is_empty() {
            return None;
        }
        let params: Vec<LtUse> = f.params.iter().map(|p| self.lt_use(&p.ty)).collect();
        let (mut mask, mut outer) = (0u64, 0u64);
        for (i, u) in params.iter().enumerate() {
            let bit = 1u64 << (i + 1).min(31);
            if u.names().iter().any(|n| ret.contains(n)) {
                mask |= bit;
            }
            if u.outer.iter().any(|n| ret.contains(n)) {
                outer |= bit;
            }
        }
        if f.this_lt.as_ref().is_some_and(|n| ret.contains(&n.0)) {
            mask |= 1;
            outer |= 1;
        }
        let this_contents = ret.iter().any(|n| own_lts.contains(n));
        Some(Tie { mask, outer, this_contents, names: ret, shared: Self::shared(f, of_this), own: own_lts.to_vec(), params, ret: ret_use })
    }

    /// The bits a returned borrow may come from when the signature names them.
    pub(super) fn tie_source(&mut self, tie: &Tie, params: &[Ty]) -> u64 {
        let named = |names: Vec<String>| names.iter().any(|n| tie.names.contains(n));
        let mut out = self.contents_bits(tie.shared);
        self.lt_names.clear();
        if tie.outer & 1 != 0 {
            out |= 1 | self.contents_bits(1);
        }
        let slots = self.lt_slots.clone();
        let mut names_of = Vec::new();
        for s in slots.iter().filter(|s| s.param == 1) {
            let own = tie.own.get(s.lt as usize).cloned();
            if own.as_ref().is_some_and(|n| tie.names.contains(n)) {
                out |= s.bit;
            }
            names_of.push((s.bit, own.into_iter().collect()));
        }
        if tie.this_contents && !slots.iter().any(|s| s.param == 1) {
            out |= CONTENTS;
            names_of.push((CONTENTS, tie.own.clone()));
        }
        for (i, (u, t)) in tie.params.iter().zip(params).enumerate() {
            let bit = 1u64 << (i + 1).min(31);
            let by_value = !t.is_ref() && t.base.amp().is_none();
            if named(u.outer.clone()) {
                out |= bit | self.contents_bits(bit);
            }
            if by_value && named(u.names()) {
                out |= bit;
            }
            let mut split = false;
            for s in slots.iter().filter(|s| s.param == bit) {
                split = true;
                let names = u.of_mark(Some(s.lt));
                if named(names.clone()) {
                    out |= s.bit;
                }
                names_of.push((s.bit, names));
            }
            if !split {
                if named(u.of_mark(None)) {
                    out |= bit << 32;
                }
                names_of.push((bit << 32, u.names()));
            }
            names_of.push((bit, u.names()));
        }
        self.lt_names = names_of;
        out
    }

    /// Checks that what a returned value with several lifetimes borrows has the lifetimes
    /// the signature says: `own Pair<'a, 'b> fn f(string<'a> x, string<'b> y)` must not
    /// give `y` as the first one.
    pub(super) fn check_ret_marks(&mut self, origins: &[Origin], v: &Spanned<Expr>) {
        let Some(ret) = self.ret_use.clone().filter(|r| !r.multi.is_empty()) else { return };
        for o in origins {
            let Origin::Param(bits, lt) = o else { continue };
            for (bit, names) in self.lt_names.clone() {
                if bits & bit == 0 {
                    continue;
                }
                let known: Vec<String> = names.into_iter().filter(|n| ret.names().contains(n)).collect();
                let expected = ret.mark_of(&known);
                let place = |k: u8| ret.multi.iter().filter_map(|m| m.get(k as usize)).cloned().collect::<Vec<_>>();
                let fits = match lt {
                    Some(k) => place(*k).iter().any(|n| known.contains(n)) || known.is_empty(),
                    None => expected.is_none(),
                };
                if !fits {
                    let is = known.iter().map(|n| format!("`'{n}`")).collect::<Vec<_>>().join(", ");
                    let e = self.err(&v.1, format!("the lifetimes of the result do not fit: what has {is} in the signature is given in another place"));
                    if let Some(n) = lt.and_then(|k| place(k).first().cloned()) {
                        e.label(format!("the signature says `'{n}` there"));
                    }
                    e.help("give the parts in the order of the lifetimes in the signature, or write the same lifetime for both");
                    return;
                }
            }
        }
    }

    /// What an argument lent as `Token t` or `&Token t` holds, without the borrow of it.
    fn arg_contents(&self, a: &Spanned<Expr>, p: Ty, lent: Vec<Origin>) -> Vec<Origin> {
        match &a.0 {
            Expr::AddrOf { inner, .. } if p.base.amp().is_some() => self.held_inside(inner),
            _ if p.is_ref() => self.held_inside(a),
            _ => lent,
        }
    }

    /// The lifetimes that something marked `lt` in an argument of type `t` has in the
    /// signature. For a type parameter (`own D d where D : Deserializer<'de>`) the `impl`
    /// of its trait says which of the lifetimes of `t` is `'de`.
    fn arg_names(&self, u: &LtUse, t: Type, lt: Lt) -> Vec<String> {
        let Some(name) = self.type_decl_name(t).filter(|_| !u.bound.is_empty()) else { return u.of_mark(lt) };
        let mut out = Vec::new();
        for (tr, given) in &u.bound {
            match (self.lt_decls.impls.get(&(name.clone(), tr.clone())), self.lt_decls.traits.get(tr)) {
                (Some(own), Some(decl)) if !own.is_empty() => {
                    let of = own.iter().enumerate().filter(|(i, _)| lt.is_none_or(|k| k as usize == *i)).filter_map(|(_, n)| n.as_ref());
                    out.extend(of.filter_map(|n| given.get(decl.iter().position(|d| d == n)?)).cloned());
                }
                _ => out.extend(given.iter().cloned()),
            }
        }
        out
    }

    /// What the result of a call borrows from the argument `i`, as the signature says.
    pub(super) fn tied_arg(&self, tie: &Tie, i: usize, a: &Spanned<Expr>, p: Ty, lent: Vec<Origin>) -> Vec<Origin> {
        let bit = 1u64 << (i + 1).min(31);
        let Some(u) = tie.params.get(i).filter(|_| tie.mask & bit != 0) else { return Vec::new() };
        let outer = tie.outer & bit != 0;
        let mut from = if outer { lent } else { self.arg_contents(a, p, lent) };
        let mut out = Vec::new();
        let parts = if outer { self.split_borrow(a, &from) } else { None };
        let split = parts.is_some();
        if let Some((borrow, inside)) = parts {
            let names: Vec<String> = u.outer.iter().filter(|n| tie.names.contains(n)).cloned().collect();
            let lt = tie.ret.mark_of(&names);
            out.extend(borrow.into_iter().map(|o| marked(o, lt)));
            from = inside;
        }
        let outer = outer && !split;
        out.extend(from.into_iter()
            .filter_map(|o| {
                let names: Vec<String> = self.arg_names(u, p.base, mark(&o)).into_iter().filter(|n| tie.names.contains(n)).collect();
                (outer || !names.is_empty()).then(|| {
                    let lt = if outer && mark(&o).is_none() { None } else { tie.ret.mark_of(&names) };
                    marked(o, lt)
                })
            }));
        out
    }

    /// What the result of a method borrows of what `this` holds, as the signature says.
    pub(super) fn tied_this(&self, tie: &Tie, held: Vec<Origin>) -> Vec<Origin> {
        if tie.own.len() < 2 {
            return held.into_iter().map(|o| marked(o, tie.ret.mark_of(&tie.own))).collect();
        }
        held.into_iter()
            .filter_map(|o| {
                let names: Vec<String> = match mark(&o) {
                    Some(k) => tie.own.get(k as usize).cloned().into_iter().collect(),
                    None => tie.own.clone(),
                };
                let names: Vec<String> = names.into_iter().filter(|n| tie.names.contains(n)).collect();
                (!names.is_empty()).then(|| marked(o, tie.ret.mark_of(&names)))
            })
            .collect()
    }

    /// The result of a call whose signature does not say which lifetime is which.
    pub(super) fn unmarked(&self, origins: Vec<Origin>) -> Vec<Origin> {
        if !self.lt_decls.several {
            return origins;
        }
        origins.into_iter().map(|o| marked(o, None)).collect()
    }

    /// Whether the parameter `root` may keep `o`, which it holds already, in the place that
    /// `o` is marked for: `this.first = this.second` puts `'b` where `'a` stands.
    pub(super) fn stays_in_place(&self, o: &Origin) -> bool {
        let Origin::Param(bits, lt) = o else { return true };
        self.lt_slots.iter().filter(|s| s.bit & bits != 0).all(|s| *lt == Some(s.lt))
    }

    /// The header with lifetimes for a function whose result may borrow from several parameters.
    pub(super) fn named_header(&self, f: &Func, lends: &dyn Fn(&str) -> bool, is_ref: &dyn Fn(usize) -> bool) -> String {
        let form = |t: &TypeExpr, mode: Mode, holds: bool| {
            let bare = with_mark(t, Mode::Read);
            // A type with more lifetimes gets all their names: `P<'a, 'b>`.
            if let TypeExpr::Named { name, .. } | TypeExpr::Generic { name, .. } = &bare {
                if let Some(n) = self.lt_decls.of.get(name).map(|l| l.len()).filter(|&n| n >= 2) {
                    let word = match mode { Mode::Mut => "mut ", Mode::Own => "own ", Mode::Read => "" };
                    let args = (0..n).map(|i| format!("'{}", (b'a' + (i % 26) as u8) as char));
                    let types = match &bare {
                        TypeExpr::Generic { args, .. } => args.iter().map(|a| a.0.to_string()).collect(),
                        _ => Vec::new(),
                    };
                    let short = name.rsplit(['.', ':']).next().unwrap_or(name);
                    return format!("{word}{short}<{}>", args.chain(types).collect::<Vec<_>>().join(", "));
                }
            }
            match (&bare, holds) {
                (TypeExpr::Named { name, .. } | TypeExpr::Generic { name, .. }, true) if name != "string" && self.lt_decls.of.get(name).map_or(true, |l| l.len() < 2) && mode != Mode::Mut => {
                    let text = crate::parser::new_lifetime_form("a", Mode::Own, &bare).0;
                    if mode == Mode::Own { text } else { text.trim_start_matches("own ").to_string() }
                }
                _ => crate::parser::new_lifetime_form("a", mode, &bare).0,
            }
        };
        let params = f
            .params
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let mode = match p.mode { Mode::Mut => "mut ", Mode::Own => "own ", Mode::Read => "" };
                if lends(&p.name.0) { format!("{} {}", form(&p.ty.0, p.mode, !is_ref(i)), p.name.0) } else { format!("{mode}{} {}", p.ty.0, p.name.0) }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let ret = form(&f.ret.0, type_mark(&f.ret.0), !self.ret_ty.is_ref());
        format!("{ret} fn {}({params})", f.name.0.rsplit(['.', ':']).next().unwrap_or(&f.name.0))
    }
}

/// Whether a type borrows as it is written: text, a slice, a `&`, or a type of `count`.
fn borrows_as_written(t: &TypeExpr, count: &HashMap<String, usize>) -> bool {
    match t {
        TypeExpr::Named { name, .. } => name == "string" || count.contains_key(name),
        TypeExpr::Generic { name, args, .. } => count.contains_key(name) || args.iter().any(|a| borrows_as_written(&a.0, count)),
        TypeExpr::Tuple { elems, .. } => elems.iter().any(|e| borrows_as_written(&e.0, count)),
        TypeExpr::Array { len: None, .. } | TypeExpr::Ptr { amp: true, .. } => true,
        TypeExpr::Array { elem, .. } => borrows_as_written(&elem.0, count),
        TypeExpr::Lifetime { .. } => true,
        TypeExpr::Ptr { .. } | TypeExpr::Func { .. } | TypeExpr::Value { .. } => false,
    }
}

//! Indexers, like Rust's `Index` / `IndexMut`: `impl Index<string> for Config`
//! lets `cfg["port"]` call `index(key)`; a change (`cfg["port"] = v`, a
//! `mut this` method on it) calls `indexMut(key)`. A type can have one indexer
//! for each key type; the parser names the methods `index[string]`,
//! `indexMut[string]`, and `x[key]` picks the one whose key type fits.

use super::*;

impl Checker<'_> {
    /// The indexers (`index[K]` methods) of a type.
    pub(super) fn indexers_of(&self, t: Type) -> Vec<String> {
        let keys: Vec<usize> = match t {
            Type::Tuple(_) => crate::types::keys_and_args(t).into_iter().map(|k| k.0).collect(),
            _ => type_key(t).into_iter().collect(),
        };
        let mut v: Vec<String> = self.methods.keys().filter(|(k, n)| keys.contains(k) && n.starts_with("index[")).map(|(_, n)| n.clone()).collect();
        v.sort();
        v
    }

    /// `t[index]` on a type with `impl Index<K>`: checks the key, records the
    /// method and gives the element type. `None` when `t` has no indexer.
    pub(super) fn pick_indexer(&mut self, t: Type, index: &Spanned<Expr>, write: bool) -> Option<Option<Ty>> {
        let span = index.1.clone();
        let mut names = self.indexers_of(t);
        let outer = t;
        let mut t = t;
        if names.is_empty() {
            // Through `Deref` (`g["a"]` on the guard of a `Mutex<Config>`).
            let mut steps = Vec::new();
            let mut cur = t;
            while names.is_empty() && steps.len() < 8 {
                let next = self.deref_target(cur)?;
                if write && !crate::types::has_impl(cur, "std::core::DerefMut") {
                    let wn = self.base_type_name(cur);
                    self.err(&span, format!("cannot change an element inside `{cur}`: `{cur}` has `Deref` but not `DerefMut`"))
                        .help(format!("only reading works here; give `{wn}` the trait `DerefMut` to allow changes"));
                }
                steps.push(write);
                cur = next;
                names = self.indexers_of(cur);
            }
            if names.is_empty() {
                return None;
            }
            t = cur;
            self.index_derefs.insert((span.start, span.end), steps);
        }
        let _ = outer;
        let mut sigs = Vec::new();
        for n in &names {
            if let Some(sig) = self.type_method(t, &(n.clone(), span.clone()), &span) {
                sigs.push((n.clone(), sig));
            }
        }
        let chosen = if sigs.len() == 1 {
            sigs.pop()
        } else {
            let kt = self.peek_type(index);
            let lit = matches!(index.0, Expr::StructLit { .. });
            let fits = |p: Type| {
                p == kt.base || (p.is_int() && kt.base.is_int() && matches!(index.0, Expr::Int(_)))
                    // `s[1..3]`: a literal of the same generic struct (`RangeInclusive<usize>`), its numbers take the type
                    || (lit && crate::checker::generics::same_template(p, kt.base))
            };
            let mut found: Vec<(String, MethodSig)> = sigs.iter().filter(|(_, s)| s.params.first().is_some_and(|p| p.base == kt.base)).cloned().collect();
            if found.is_empty() {
                found = sigs.iter().filter(|(_, s)| s.params.first().is_some_and(|p| fits(p.base))).cloned().collect();
            }
            if found.is_empty() {
                // `r := 2..<4; s[r]`: the numbers of the range get the type of the key (like Rust).
                if let Some((_, sig)) = sigs.iter().find(|(_, s)| s.params.first().is_some_and(|p| crate::checker::generics::same_template(p.base, kt.base))) {
                    let want = sig.params[0].base;
                    self.note_lit(index, want);
                }
            }
            if found.len() == 1 {
                found.pop()
            } else {
                if !kt.is_unknown() {
                    let keys: Vec<String> = sigs.iter().filter_map(|(_, s)| s.params.first().map(|p| format!("`{}`", p.base))).collect();
                    self.err(&span, format!("`{t}` has no indexer for a key of type `{kt}`"))
                        .help(format!("its keys are {}", keys.join(", ")));
                }
                self.check_expr(index, None, Ctx::Read);
                self.take_origins();
                return Some(None);
            }
        };
        let (mut name, mut sig) = chosen?;
        if write {
            let mname = name.replacen("index[", "indexMut[", 1);
            match self.type_method(t, &(mname.clone(), span.clone()), &span) {
                Some(ms) => {
                    name = mname;
                    sig = ms;
                }
                None => {
                    let key = sig.params.first().map(|p| p.base.to_string()).unwrap_or_default();
                    let wn = self.base_type_name(t);
                    self.err(&span, format!("cannot change an element of `{t}`: it has `Index<{key}>` but not `IndexMut<{key}>`"))
                        .label("a change goes through `indexMut`")
                        .help(format!("only reading works here; add `impl IndexMut<{key}> for {wn} {{ mut T fn indexMut(mut this, {key} key) {{ ... }} }}`"));
                }
            }
        }
        // `impl<K, V, Q> Index<Q> for HashMap<K, V>`: `Q` from the key (like a method's own parameter).
        let own_gp = self.method_key(t, &name).and_then(|k| self.method_generics.get(&(k, name.clone())).map(|g| g.0.clone()));
        if let Some(gp) = own_gp {
            let args = std::slice::from_ref(index);
            let Some(mut env) = self.infer_generic_env(&gp, &sig.params, sig.ret, args, &span, None, "the indexer", &name) else {
                self.check_expr(index, None, Ctx::Read);
                self.take_origins();
                return Some(None);
            };
            self.refine_literal_args(t, &name, args, &sig.params, &mut env);
            sig = MethodSig {
                receiver: sig.receiver,
                params: sig.params.iter().map(|p| self.subst_ty(*p, &env)).collect(),
                ret: self.subst_ty(sig.ret, &env),
            };
            self.check_outer_bounds(t, &name, &env, &span);
            self.note_generic_call(&gp, &env, &span);
        }
        let Some(kt) = sig.params.first().copied() else { return Some(None) };
        self.index_keys.insert((span.start, span.end), kt.base);
        self.check_expr_expect(index, Ty::value(kt.base), Ctx::Read);
        self.take_origins();
        // `c["a"] += 1` reads and writes the same `c["a"]`: `indexMut` stays.
        let keep = self.index_calls.get(&(span.start, span.end)).is_some_and(|n| n.starts_with("indexMut[") && !write);
        if !keep {
            self.index_calls.insert((span.start, span.end), name);
        }
        self.index_out.insert((span.start, span.end), sig.ret.base);
        Some(Some(Ty::value(sig.ret.base)))
    }

    /// A `mut this` method called on `x[key]`: the element is reached through
    /// `indexMut` instead of `index`.
    pub(super) fn index_for_change(&mut self, recv: &Expr) {
        let Expr::Index { base, index } = recv else { return };
        let key = (index.1.start, index.1.end);
        let Some(name) = self.index_calls.get(&key).cloned() else { return };
        if !name.starts_with("index[") {
            return;
        }
        let Some(bp) = self.expr_place(&base.0) else { return };
        let mname = name.replacen("index[", "indexMut[", 1);
        let span = index.1.clone();
        // The type with the indexer (inside its wrappers).
        let mut owner = bp.ty.base;
        if let Some(steps) = self.index_derefs.get(&key).cloned() {
            for _ in &steps {
                if let Some(n) = self.deref_target(owner) {
                    owner = n;
                }
            }
            self.index_derefs.insert(key, vec![true; steps.len()]);
        }
        if self.type_method(owner, &(mname.clone(), span.clone()), &span).is_some() {
            self.index_calls.insert(key, mname);
        } else {
            let t = owner;
            let k = name.trim_start_matches("index[").trim_end_matches(']').to_string();
            self.err(&span, format!("cannot change an element of `{t}`: it has `Index<{k}>` but not `IndexMut<{k}>`"))
                .label("a `mut this` method changes it through `indexMut`");
        }
    }

    /// `impl Index<K> for T` (`T fn index(this, K key)`, a borrow or a copy of
    /// the element) and `impl IndexMut<K> for T` (`mut T fn indexMut(mut this, K key)`).
    pub(super) fn check_index_impl(&mut self, imp: &ImplBlock, tr: &str, info: &ImplInfo, trspan: &Span) {
        let target = &imp.target.0;
        let Some(key) = imp.trait_args.first() else {
            self.err(trspan, format!("`{tr}` needs the type of the key"))
                .help(format!("write e.g. `impl {tr}<i32> for {target}` or `impl {tr}<string> for {target}`"));
            return;
        };
        if imp.trait_args.len() > 1 {
            self.err(&imp.trait_args[1].1, format!("`{tr}` takes one type: the type of the key"));
        }
        if !matches!(info.self_ty, Type::Struct(_) | Type::Enum(_) | Type::Tuple(_) | Type::Result(_)) && !crate::types::IMPL_BUILTINS.contains(&info.self_ty) {
            self.err(trspan, format!("only a struct, an enum, a tuple or a built-in type can have `{tr}`"));
            return;
        }
        let base = if tr == "std::core::Index" { "index" } else { "indexMut" };
        let name = indexer_name(base, &key.0);
        let keytext = type_expr_text(&key.0);
        let shown = if tr == "std::core::Index" {
            format!("T fn index(this, {keytext} key)")
        } else {
            format!("mut T fn indexMut(mut this, {keytext} key)")
        };
        for m in &imp.methods {
            if m.func.name.0 != name {
                let n = m.func.name.0.split('[').next().unwrap_or_default().to_string();
                self.err(&m.func.name.1, format!("`{n}` is not a method of trait `{tr}`"))
                    .help(format!("`{tr}` has only `{shown}`; put other methods into a separate `impl {target} {{ ... }}`"));
            }
        }
        let Some(m) = imp.methods.iter().find(|m| m.func.name.0 == name) else {
            self.err(trspan, format!("`impl {tr}<{keytext}> for {target}` is missing the method `{base}`"))
                .help(format!("add `{shown} {{ ... }}`"));
            return;
        };
        let Some(have) = self.methods.get(&(info.template, name.clone())).cloned() else { return };
        let one_key = have.params.len() == 1;
        let ok = if tr == "std::core::Index" {
            have.receiver == Some(Mode::Read) && one_key && have.ret.base != Type::Void && (have.ret.reference == RefKind::Shared || have.ret.base.is_copy())
        } else {
            have.receiver == Some(Mode::Mut) && one_key && have.ret.reference == RefKind::Mut
        };
        if !ok {
            self.err(&m.func.name.1, format!("method `{base}` does not match trait `{tr}<{keytext}>`"))
                .label(format!("it must be `{shown}`"))
                .help(if tr == "std::core::Index" {
                    "it takes `this` and the key, and returns a borrow of the element (or a copy of a number), e.g. `T fn index(this, string key) { return this.items[...]; }`"
                } else {
                    "it takes `mut this` and the key, and returns a `mut` borrow of the element, e.g. `mut T fn indexMut(mut this, string key) { return this.items[...]; }`"
                });
            return;
        }
        if tr == "std::core::IndexMut" {
            let iname = indexer_name("index", &key.0);
            match self.methods.get(&(info.template, iname)).cloned() {
                None => {
                    self.err(trspan, format!("`{target}` has `IndexMut<{keytext}>` but not `Index<{keytext}>`"))
                        .help(format!("add `impl Index<{keytext}> for {target} {{ T fn index(this, {keytext} key) {{ ... }} }}` giving the same type"));
                }
                Some(i) => {
                    if i.ret.base.to_string() != have.ret.base.to_string() && !i.ret.is_unknown() {
                        self.err(&m.func.ret.1, format!("`indexMut` must give the same type as `index` (`{}`)", i.ret.base));
                    }
                    if i.params.first().map(|p| p.base.to_string()) != have.params.first().map(|p| p.base.to_string()) {
                        self.err(&m.func.name.1, "`indexMut` must take the same key type as `index`");
                    }
                }
            }
        }
    }
}

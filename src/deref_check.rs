//! Automatic dereference, like Rust's `Deref` / `DerefMut`: a struct with
//! `impl Deref` lets `.field` and `.method()` reach the value it holds when it
//! has no such field or method itself (`b.name` on a `Box<Player>` is
//! `b.deref().name`). Changes (`b.name = ...`, a `mut this` method) go
//! through `derefMut`, so they need `impl DerefMut`.

use super::*;
use crate::types::has_impl;

/// Wrappers inside wrappers (`Box<Box<T>>`) are opened at most this many times.
pub(super) const MAX_DEREFS: usize = 8;

impl Checker<'_> {
    /// What `deref()` of a value of this type gives (`None`: no `impl Deref`).
    pub(super) fn deref_target(&mut self, t: Type) -> Option<Type> {
        let Type::Struct(sid) = t else { return None };
        if let Some(r) = self.deref_cache.get(&sid) {
            return *r;
        }
        let r = self.plain_method_ret(t, "deref", "std::core::Deref").filter(|r| *r != t && *r != Type::Unknown);
        self.deref_cache.insert(sid, r);
        r
    }

    /// The next type a method is looked for on: the value inside a wrapper, or
    /// the slice of all elements of an array (Rust's unsizing), so that
    /// `arr.first()` finds the method of `T[]`.
    pub(super) fn method_step(&mut self, t: Type) -> Option<Type> {
        match t {
            Type::Array(_) => t.elem().map(crate::types::intern_slice),
            _ => self.deref_target(t),
        }
    }

    /// Whether `.name` is a field (or tuple element) of the type itself, without dereference.
    pub(super) fn direct_member(&self, t: Type, name: &Spanned<String>) -> bool {
        match t {
            Type::Struct(sid) => self.field_ty(sid, &name.0).is_some(),
            Type::Tuple(_) => self.member_of(t, name).is_some(),
            _ => false,
        }
    }

    /// `direct_member` that the code at `name` may use (not a private field of another module).
    pub(super) fn usable_member(&self, t: Type, name: &Spanned<String>) -> bool {
        self.direct_member(t, name) && !matches!(t, Type::Struct(sid) if self.hidden_field(sid, name))
    }

    /// Whether `t.name(...)` calls a function kept in a field of `t` itself.
    pub(super) fn function_field(&self, t: Type, name: &Spanned<String>) -> bool {
        self.usable_member(t, name) && matches!(t, Type::Struct(sid) if self.field_ty(sid, &name.0).is_some_and(|f| matches!(f.base, Type::Func(_)) || self.callable(f.base).is_some()))
    }

    /// Opens `t` with `deref()` until `found` says yes; records the calls for
    /// the field or method name at `key` and gives the type reached.
    pub(super) fn deref_to(&mut self, t: Type, key: &Span, found: impl Fn(&Self, Type) -> bool) -> Option<Type> {
        let mut steps = Vec::new();
        let mut cur = t;
        while steps.len() < MAX_DEREFS {
            let next = self.method_step(cur)?;
            steps.push(cur);
            cur = next;
            if found(self, cur) {
                let write = self.deref_write;
                let mut muts = Vec::new();
                for &w in &steps {
                    if write && !matches!(w, Type::Array(_)) && !has_impl(w, "std::core::DerefMut") {
                        let wn = self.base_type_name(w);
                        self.err(key, format!("cannot change the `{cur}` inside `{w}`: `{w}` has `Deref` but not `DerefMut`"))
                            .label("a change goes through `derefMut`")
                            .help(format!("only reading works here; give `{}` the trait `DerefMut` to allow changes", wn));
                    }
                    muts.push(write);
                }
                self.derefs.insert((key.start, key.end), muts);
                return Some(cur);
            }
        }
        None
    }

    /// `*b` on a wrapper with `impl Deref` (`*guard = 5`, `x := *b`): safe, unlike
    /// `*p` on a pointer. Gives `None` when `p` is not such a wrapper; its type is
    /// then left in `deref_peeked` for the pointer check.
    pub(super) fn deref_wrapper(&mut self, p: &Spanned<Expr>, star: &Span, write: bool) -> Option<Ty> {
        let t = if is_deref_place(&p.0) {
            self.deref_place_type(p, false)
        } else {
            let t = self.check_expr(p, None, Ctx::Read);
            self.take_origins();
            t
        };
        if t.is_unknown() {
            self.deref_peeked = Some(t);
            return None;
        }
        if let Some((elem, mutable)) = t.base.amp() {
            self.check_ref_deref(p, star, elem, mutable, write);
            return Some(Ty::value(elem));
        }
        let Some(target) = (if t.base.ptr().is_some() { None } else { self.deref_target(t.base) }) else {
            self.deref_peeked = Some(t);
            return None;
        };
        let w = t.base;
        if write {
            if !has_impl(w, "std::core::DerefMut") {
                let wn = self.base_type_name(w);
                self.err(star, format!("cannot change the `{target}` inside `{w}`: `{w}` has `Deref` but not `DerefMut`"))
                    .label("a change goes through `derefMut`")
                    .help(format!("only reading works here; give `{wn}` the trait `DerefMut` to allow changes"));
            }
            if let Some(m) = self.derefs.get_mut(&(p.1.start, p.1.end)) {
                // `**b = v`: the inner wrapper is opened for changing too.
                m.iter_mut().for_each(|x| *x = true);
            }
            if let Some(pl) = self.expr_place(&p.0) {
                let text = expr_text(&p.0).map(|n| format!("change `*{n}`")).unwrap_or("change this value".to_string());
                if self.check_changeable(pl.root, star, &text) {
                    self.access_part(pl.root, &pl.part, Access::Write, star);
                }
            }
        }
        let e = self.derefs.entry((star.start, star.end)).or_insert_with(|| vec![false]);
        e[0] |= write;
        Some(Ty::value(target))
    }

    /// `v := *b` keeps a borrow of the value inside the wrapper; taking it out
    /// (`own *b`, storing it in an owner) is not possible.
    pub(super) fn keep_deref_value(&mut self, e: &Spanned<Expr>, t: Ty, ctx: Ctx) -> (Ty, Vec<Origin>) {
        if ctx == Ctx::Bind {
            if let Some(pl) = self.expr_place(&e.0) {
                return self.bind_place(&pl, &e.1);
            }
        }
        self.err(&e.1, format!("cannot take the `{t}` out of its wrapper with `*`"))
            .label("`*` only reads or changes the value in place")
            .help("borrow it (`v := *b;`), make a copy (`own (*b).copy()`), or take it out with a method of the wrapper (e.g. `own b.take()` for a `Box`)");
        (t, Vec::new())
    }

    /// A method that only the value inside a wrapper has (`b.heal(5)` on a
    /// `Box<Player>`): the type that has it, with the `deref` calls recorded.
    pub(super) fn deref_for_method(&mut self, t: Type, method: &Spanned<String>) -> Option<Type> {
        let has = |c: &Self, t: Type| (c.method_at(t, &method.0).is_some() || c.own_variant(t, &method.0).is_some()) && !c.hidden_method(t, method);
        let mut cur = t;
        let mut inner = None;
        for _ in 0..MAX_DEREFS {
            match self.method_step(cur) {
                Some(n) if has(self, n) => {
                    inner = Some(n);
                    break;
                }
                Some(n) => cur = n,
                None => break,
            }
        }
        let inner = inner?;
        let name = if self.method_at(inner, &method.0).is_some() { method.0.clone() } else { self.own_variant(inner, &method.0)? };
        let receiver = self.methods.get(&(self.method_key(inner, &name)?, name)).and_then(|m| m.receiver);
        if receiver == Some(Mode::Own) {
            self.err(&method.1, format!("`{}` takes `own this`, so it cannot be called on the `{inner}` inside `{t}`", method.0))
                .label("it would take the value out of its wrapper")
                .help("take the value out first (e.g. `own b.take()` for a `Box`), then call the method");
            return Some(Type::Unknown);
        }
        let old = std::mem::replace(&mut self.deref_write, receiver == Some(Mode::Mut));
        let r = self.deref_to(t, &method.1, has);
        self.deref_write = old;
        r
    }

    /// Finds the deref targets of the places a method call starts from
    /// (`b.pos.move()`), so `expr_place` can follow them.
    pub(super) fn prefill_derefs(&mut self, e: &Expr) {
        if let Expr::Field { base, .. } | Expr::Index { base, .. } = e {
            self.prefill_derefs(&base.0);
            if let Expr::Index { index, .. } = e {
                // `cfg["a"].push(1)`: the element of an indexer.
                if let Some(p) = self.expr_place(&base.0) {
                    if matches!(p.ty.base, Type::Struct(_) | Type::Enum(_)) && !self.index_calls.contains_key(&(index.1.start, index.1.end)) {
                        self.pick_indexer(p.ty.base, index, false);
                    }
                    // `rows[0].swap(0, 1)`: the element of a type with `Sliceable`.
                    if matches!(p.ty.base, Type::Struct(_)) && !self.index_calls.contains_key(&(index.1.start, index.1.end)) {
                        self.view_elem(p.ty.base);
                    }
                }
            }
            if let Some(p) = self.expr_place(&base.0) {
                let mut t = p.ty.base;
                for _ in 0..MAX_DEREFS {
                    match self.deref_target(t) {
                        Some(n) => t = n,
                        None => break,
                    }
                }
            }
        }
    }

    /// Records the `deref` calls on the way to the place a method is called on
    /// (`b.pos.move()` on a `Box<Player>`: `pos` is a field of the value inside).
    pub(super) fn record_field_derefs(&mut self, e: &Expr, write: bool) {
        match e {
            Expr::Index { base, .. } => self.record_field_derefs(&base.0, write),
            Expr::Field { base, field } => {
                self.record_field_derefs(&base.0, write);
                if let Some(p) = self.expr_place(&base.0) {
                    let old = std::mem::replace(&mut self.deref_write, write);
                    self.member_or_err(Ty::value(p.ty.base), field);
                    self.deref_write = old;
                }
            }
            _ => {}
        }
    }

    /// `impl Deref for W` (`T fn deref(this)`, a read-only borrow of the value
    /// inside) and `impl DerefMut for W` (`mut T fn derefMut(mut this)`, the same `T`).
    pub(super) fn check_deref_impl(&mut self, imp: &ImplBlock, tr: &str, info: &ImplInfo, trspan: &Span) {
        let (name, shown) = if tr == "std::core::Deref" { ("deref", "T fn deref(this)") } else { ("derefMut", "mut T fn derefMut(mut this)") };
        let target = &imp.target.0;
        if !matches!(info.self_ty, Type::Struct(_)) {
            self.err(trspan, format!("only a struct can have `{tr}`"));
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
        let (recv, refk) = if tr == "std::core::Deref" { (Mode::Read, RefKind::Shared) } else { (Mode::Mut, RefKind::Mut) };
        let borrow_ok = have.ret.reference == refk || (tr == "std::core::Deref" && have.ret.base.is_copy() && have.ret.reference == RefKind::None);
        if have.receiver != Some(recv) || !have.params.is_empty() || !borrow_ok {
            self.err(&m.func.name.1, format!("method `{name}` does not match trait `{tr}`"))
                .label(format!("it must be `{shown}`"))
                .help(if tr == "std::core::Deref" {
                    "it takes only `this` and returns a borrow of the value inside, e.g. `T fn deref(this) { return this.value; }`"
                } else {
                    "it takes only `mut this` and returns a `mut` borrow of the value inside, e.g. `mut T fn derefMut(mut this) { return this.value; }`"
                });
            return;
        }
        if tr == "std::core::DerefMut" {
            if !has_impl(info.self_ty, "std::core::Deref") {
                self.err(trspan, format!("`{target}` has `DerefMut` but not `Deref`"))
                    .help(format!("add `impl Deref for {target} {{ T fn deref(this) {{ ... }} }}` returning the same type"));
                return;
            }
            if let Some(d) = self.methods.get(&(info.template, "deref".to_string())).cloned() {
                if d.ret.base.to_string() != have.ret.base.to_string() && !d.ret.is_unknown() {
                    self.err(&m.func.ret.1, format!("`derefMut` must give the same type as `deref` (`{}`)", d.ret.base));
                }
            }
        }
    }
}

//! Automatic dereference in the native compiler: `b.name` on a `Box<Player>`
//! calls `deref` (or `derefMut`) of the `Box` first, as the checker recorded.

use super::*;

impl Gen<'_> {
    /// The `deref` steps recorded for the field or method name at `key`.
    pub(super) fn deref_steps(&self, key: &Span) -> Option<Vec<bool>> {
        self.info.derefs.get(&(key.start, key.end)).cloned()
    }

    /// What `deref()` of a `t` gives.
    pub(super) fn deref_ty(&self, t: &Ty) -> Option<Ty> {
        if let Ty::Array(e, _) = t {
            // `arr.first()`: the slice of all its elements.
            return Some(Ty::Slice(e.clone()));
        }
        let (key, env) = self.method_target(t, "deref")?;
        self.peek_sig(&key, &env).map(|s| s.ret)
    }

    /// The type reached from `t` by the steps recorded at `key` (`t` when there are none).
    pub(super) fn derefed_ty(&self, t: Ty, key: &Span) -> Option<Ty> {
        let Some(steps) = self.deref_steps(key) else { return Some(t) };
        let mut t = t;
        for _ in steps {
            t = self.deref_ty(&t)?;
        }
        Some(t)
    }

    /// Calls the recorded `deref` / `derefMut` methods on the value at `addr`:
    /// the address of the value inside.
    pub(super) fn open_derefs(&mut self, addr: String, t: Ty, key: &Span) -> R<(String, Ty)> {
        let Some(steps) = self.deref_steps(key) else { return Ok((addr, t)) };
        let (mut addr, mut t) = (addr, t);
        for m in steps {
            (addr, t) = self.deref_step(addr, t, m, key)?;
        }
        Ok((addr, t))
    }

    /// The elements of a value used like an array, through `Deref` when it is
    /// a wrapper (`TABLE[3]` on a `LazyLock<i32[4]>`); `None` for other types.
    pub(super) fn view_elem_ty(&self, t: &Ty) -> Option<Ty> {
        match t {
            Ty::Array(el, _) | Ty::Slice(el) => Some((**el).clone()),
            Ty::Struct(_) => match self.ctx.heap_kind(t) {
                Some((H_LIST, el)) => el,
                _ => self.view_elem_ty(&self.deref_ty(t)?),
            },
            _ => None,
        }
    }

    /// Whether `t` is used like an array through `Deref` (not `Sliceable`).
    pub(super) fn derefs_to_view(&self, t: &Ty) -> bool {
        matches!(t, Ty::Struct(_)) && !matches!(self.ctx.heap_kind(t), Some((H_LIST | H_STRING, _))) && self.method_target(t, "slice").is_none() && self.deref_ty(t).is_some()
    }

    /// One `deref` (`m`: `derefMut`) of the value at `addr`: the address of the value inside.
    pub(super) fn deref_step(&mut self, addr: String, t: Ty, m: bool, key: &Span) -> R<(String, Ty)> {
        if let Ty::Array(e, n) = &t {
            let st = Ty::Slice(e.clone());
            let a = self.alloca(&st, "slice");
            self.emit(&format!("store {{ ptr, i64 }} {{ ptr undef, i64 {n} }}, ptr {a}"));
            self.emit(&format!("store ptr {addr}, ptr {a}"));
            return Ok((a, st));
        }
        if let Some((H_BOX, Some(el))) = self.ctx.heap_kind(&t) {
            // A `Box` holds a pointer to its value.
            let b = self.tmp();
            self.emit(&format!("{b} = load ptr, ptr {addr}"));
            return Ok((b, el));
        }
        let m = m && self.method_target(&t, "derefMut").is_some();
        let name = if m { "derefMut" } else { "deref" };
        let Some((k, env)) = self.method_target(&t, name) else { return self.fail(key, "this dereference") };
        let Some((fname, sig)) = self.resolve(&k, env) else { return self.fail(key, "this dereference") };
        self.want_addr = true;
        let r = self.emit_call(&fname, &sig, vec![format!("ptr {addr}")]);
        self.want_addr = false;
        let (v, vt) = r?;
        let addr = if vt.is_mem() || sig.how == Ret::Borrow {
            v
        } else {
            // A copy value (`Box<i32>`): kept in a temporary.
            let a = self.alloca(&vt, "deref");
            self.store(&a, &v, &vt);
            a
        };
        Ok((addr, vt))
    }
}

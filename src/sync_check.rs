//! Checks for the types of `std::sync` (`Atomic<T>`, `Mutex<T>`, `OnceLock<T>`):
//! values that can be changed through a read-only borrow (interior
//! mutability, like Rust's `UnsafeCell`), so they can sit in a non-`mut` `static`.

use super::*;

pub(super) const GUARD: &str = "std::sync::MutexGuard";

impl Checker {
    /// Whether a new value of this type keeps borrowing the receiver of the
    /// method that made it (`m.lock()` gives a guard that points to `m`).
    pub(super) fn keeps_receiver(&self, t: Type) -> bool {
        matches!(t, Type::Struct(sid) if self.base_struct_name(sid) == GUARD)
    }

    /// `return own m.lock();` where `m` is a local variable: the guard would
    /// point to a `Mutex` that no longer exists.
    pub(super) fn guard_escape(&mut self, origins: &[Origin], span: &Span) {
        for o in origins {
            if let Origin::Local { target, .. } = o {
                let v = &self.vars[*target];
                if v.param.is_none() && v.global.is_none() {
                    let name = v.name.clone();
                    self.err(span, format!("the guard points to `{name}`, which ends when this function returns"))
                        .label("the guard would outlive its `Mutex`")
                        .help(format!("lock a `Mutex` that lives longer (a `static`, or one passed in as a parameter), or return the value instead of the guard"));
                    return;
                }
            }
        }
    }

    /// Whether a value of this type can change through a read-only borrow
    /// (it holds an `Atomic`, `Mutex` or `OnceLock`).
    pub(super) fn has_interior_mut(&self, t: Type) -> bool {
        match t {
            Type::Struct(sid) => {
                if crate::types::has_impl(t, "std::core::InnerMut") {
                    return true;
                }
                self.structs.get(&sid).is_some_and(|s| s.fields.iter().any(|(_, ft)| self.has_interior_mut(ft.base)))
            }
            Type::Array(id) => self.has_interior_mut(crate::types::array_info(id).0),
            Type::Tuple(id) => crate::types::tuple_elems(id).into_iter().any(|e| self.has_interior_mut(e)),
            _ => false,
        }
    }
}

//! Checks for types with `InnerMut`, like those of `std::sync` (`Atomic<T>`, `Mutex<T>`):
//! values that can be changed through a read-only borrow (interior
//! mutability, like Rust's `UnsafeCell`), so they can sit in a non-`mut` `static`.

use super::*;

impl Checker<'_> {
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

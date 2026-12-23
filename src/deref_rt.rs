//! Automatic dereference in the interpreter: `b.name` on a `Box<Player>`
//! calls `deref()` (or `derefMut()`) first, as the checker recorded.

use super::*;

impl Interpreter<'_> {
    /// The value `.field` / `.method()` at `key` works on: `this` opened by the
    /// recorded `deref` calls (unchanged when there are none).
    pub(super) fn open_derefs(&mut self, key: &Span, this: Value) -> RResult<Value> {
        let Some(steps) = self.info.derefs.get(&(key.start, key.end)).cloned() else {
            return Ok(this);
        };
        let mut cur = this;
        for m in steps {
            // `arr.first()`: an array is used as the slice of all its elements.
            let array = match &cur {
                Value::Ref(s, path) => matches!(at(&s.borrow(), path), Value::Array(_)),
                v => matches!(v, Value::Array(_)),
            };
            if array {
                continue;
            }
            let this = match cur {
                Value::Ref(..) => cur,
                // A value nobody owns here (a fresh one was lent by the caller).
                v => self.unowned(v),
            };
            cur = self.call_view_method(this, if m { "derefMut" } else { "deref" }, key)?;
        }
        Ok(cur)
    }

    /// Follows a `.field` step from a location, through `deref` when recorded.
    pub(super) fn step_field(&mut self, loc: (Slot, Vec<usize>), field: &Spanned<String>) -> RResult<(Slot, Vec<usize>)> {
        if !self.info.derefs.contains_key(&(field.1.start, field.1.end)) {
            return Ok(self.step(loc, &field.0));
        }
        let loc = match self.open_derefs(&field.1, Value::Ref(loc.0, loc.1))? {
            Value::Ref(s, path) => (s, path),
            v => (slot(v), Vec::new()),
        };
        Ok(self.step(loc, &field.0))
    }
}

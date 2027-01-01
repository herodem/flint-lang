//! The atomic functions of std::core in the interpreter.

use super::*;

impl Interpreter<'_> {
    /// `ptr::read(p)` / `ptr::write(p, v)` of std::ptr: the value at the place,
    /// without moving it out; a new value put there without dropping the old one.
    pub(super) fn ptr_intrinsic(&mut self, name: &str, args: Vec<Value>, span: &Span) -> RResult<Value> {
        let mut args = args.into_iter();
        let p = deref(args.next().expect("checker guarantees the pointer"));
        if name == "copy" {
            let to = deref(args.next().expect("checker guarantees the pointer"));
            let count = heap::int(deref(args.next().expect("checker guarantees the count")));
            let (Value::Ptr(from), Value::Ptr(to)) = (p, to) else { unreachable!("checker guarantees pointers") };
            // First all of them are read: the places may overlap.
            let mut values = Vec::new();
            for i in 0..count {
                let (s, path) = self.ptr_target(self.ptr_move(from.clone(), i, span)?, span)?;
                values.push(at(&s.borrow(), &path).clone());
            }
            for (i, v) in values.into_iter().enumerate() {
                let (s, path) = self.ptr_target(self.ptr_move(to.clone(), i as i128, span)?, span)?;
                *at_mut(&mut s.borrow_mut(), &path) = v;
            }
            return Ok(Value::Void);
        }
        if name == "dropInPlace" {
            let count = heap::int(args.next().expect("checker guarantees the count"));
            let Value::Ptr(p) = p else { unreachable!("checker guarantees a pointer") };
            for i in 0..count {
                let (s, path) = self.ptr_target(self.ptr_move(p.clone(), i, span)?, span)?;
                let v = std::mem::replace(at_mut(&mut s.borrow_mut(), &path), Value::Void);
                self.drop_value(v, span)?;
            }
            return Ok(Value::Void);
        }
        let (s, path) = self.ptr_target(p, span)?;
        if name == "read" {
            return Ok(deref(at(&s.borrow(), &path).clone()));
        }
        let v = args.next().expect("checker guarantees the value");
        *at_mut(&mut s.borrow_mut(), &path) = v;
        Ok(Value::Void)
    }

    /// The atomic functions of std::core (`atomicLoad(p, order)`...) on the
    /// value the pointer points to. Only one thread runs at a time and
    /// the turn does not change inside, so every operation is simply done on the value in
    /// its place (as if with `SeqCst`).
    pub(super) fn atomic_intrinsic(&mut self, name: &str, args: Vec<Value>, span: &Span) -> RResult<Value> {
        let mut args = args.into_iter().map(deref);
        let p = args.next().expect("checker guarantees the pointer");
        let (s, path) = self.ptr_target(p, span)?;
        let old = deref(at(&s.borrow(), &path).clone());
        let mut arg = move || args.next().expect("checker guarantees the arguments");
        let new = match name {
            "atomicLoad" => return Ok(old),
            "atomicIsLockFree" => return Ok(Value::Bool(lock_free(&old))),
            "atomicStore" => {
                *at_mut(&mut s.borrow_mut(), &path) = arg();
                return Ok(Value::Void);
            }
            "atomicSwap" => arg(),
            "atomicCompareExchange" => {
                let (expected, desired) = (arg(), arg());
                if !same_bits(&old, &expected) {
                    return Ok(Value::Result(false, Box::new(old)));
                }
                *at_mut(&mut s.borrow_mut(), &path) = desired;
                return Ok(Value::Result(true, Box::new(old)));
            }
            "atomicAdd" | "atomicSub" | "atomicAnd" | "atomicOr" | "atomicXor" => match atomic_op(name, &old, &arg()) {
                Some(v) => v,
                None => return Err(runtime_error(span, format!("`{name}` works only on built-in numbers and `bool`, not on this value"))),
            },
            _ => return Err(runtime_error(span, format!("internal error: the interpreter has no built-in function `{name}`"))),
        };
        *at_mut(&mut s.borrow_mut(), &path) = new;
        Ok(old)
    }
}

/// Like the native compiler: one number (up to 64 bits), `bool`, pointer or
/// enum without data has atomic instructions; other values use a lock.
fn lock_free(v: &Value) -> bool {
    match v {
        Value::Int(_, t) | Value::UInt(_, t) => int_bits(*t) <= 64,
        Value::Float(..) | Value::Bool(_) | Value::Char(_) | Value::Ptr(_) => true,
        Value::Enum(_, _, data) => data.is_empty(),
        _ => false,
    }
}

/// Like `compareExchange` in C++: the values are compared bit by bit
/// (so `-0.0` differs from `0.0`, and a NaN equals the same NaN).
fn same_bits(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Float(x, _), Value::Float(y, _)) => x.to_bits() == y.to_bits(),
        (Value::Struct(_, x), Value::Struct(_, y)) | (Value::Tuple(x), Value::Tuple(y)) | (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same_bits(a, b))
        }
        _ => values_equal(a, b),
    }
}

/// `atomicAdd` ... `atomicXor`: the new value. Integers wrap around like C++ and Rust atomics.
fn atomic_op(method: &str, a: &Value, b: &Value) -> Option<Value> {
    Some(match (a, b) {
        (Value::Bool(x), Value::Bool(y)) => Value::Bool(match method {
            "atomicAnd" => *x && *y,
            "atomicOr" => *x || *y,
            _ => x ^ y,
        }),
        (Value::Float(x, t), Value::Float(y, _)) => {
            let r = if method == "atomicAdd" { x + y } else { x - y };
            cast(Value::Float(r, *t), *t)
        }
        _ => {
            let t = match a {
                Value::Int(_, t) | Value::UInt(_, t) => *t,
                _ => return None,
            };
            let bits = |v: &Value| match v {
                Value::Int(i, _) => *i as u128,
                Value::UInt(u, _) => *u,
                _ => 0,
            };
            let (x, y) = (bits(a), bits(b));
            let r = match method {
                "atomicAdd" => x.wrapping_add(y),
                "atomicSub" => x.wrapping_sub(y),
                "atomicAnd" => x & y,
                "atomicOr" => x | y,
                _ => x ^ y,
            };
            cast(Value::UInt(r, Type::U128), t)
        }
    })
}

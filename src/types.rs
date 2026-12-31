//! Built-in types of Flint.

use crate::tables::HashMap;
use std::cell::RefCell;
use std::rc::Rc;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Type {
    I8,
    I16,
    I32,
    I64,
    I128,
    Isize,
    U8,
    U16,
    U32,
    U64,
    U128,
    Usize,
    F32,
    F64,
    Bool,
    /// `char`: one Unicode scalar value (4 bytes), like Rust's `char`.
    Char,
    Str,
    Void,
    /// A function type, e.g. `i32 fn(i32, i32)`; the number refers to [`fn_sig`].
    Func(usize),
    /// A lambda that uses variables of the function around it: every one has a type
    /// of its own; the number refers to [`closure`].
    Closure(usize),
    /// A struct; the number refers to [`register_struct`].
    Struct(usize),
    /// An enum; the number refers to [`register_enum`].
    Enum(usize),
    /// A tuple such as `(i32, string)`; the number refers to [`intern_tuple`].
    Tuple(usize),
    /// `Result<T, E>`: a value or an error; the number refers to [`intern_result`].
    Result(usize),
    /// A fixed-length array such as `i32[3]`; the number refers to [`intern_array`].
    Array(usize),
    /// A slice `i32[]`: a borrowed part of an array of any length; the number
    /// refers to [`intern_slice`]. Never owned.
    Slice(usize),
    /// A raw pointer `i32*`; the number refers to [`intern_ptr`] (element type
    /// and whether data may be written through it). Copied like a number.
    Ptr(usize),
    /// A borrow kept inside another value: what a function without `own` puts
    /// into its `Option<T>` result (Rust's `Option<&T>`); the number refers to
    /// [`intern_borrow`] (the borrowed type and whether it is lent for changing).
    /// Written and shown as the borrowed type itself.
    Borrow(usize),
    /// A borrow written in the type, `&i32` / `&mut i32` (Rust's references); the
    /// number refers to [`intern_ref`]. Its value is read and written with `*r`.
    /// Only for copy types; in generic code also `&T` for any `T`.
    Ref(usize),
    /// A type parameter of a generic function, struct or `impl` (`T` in
    /// `T fn max<T>(T a, T b)`); the number refers to [`register_param`].
    Param(usize),
    /// Where `Printable::write` puts text: `mut Writer out` (`out.write(x)`,
    /// `out.format(text, args...)`). Needs no heap.
    Writer,
    /// Used by the checker after an error, so one mistake is not reported many times.
    Unknown,
}

impl Type {
    pub fn from_name(name: &str) -> Option<Type> {
        Some(match name {
            "i8" => Type::I8,
            "i16" => Type::I16,
            "i32" => Type::I32,
            "i64" => Type::I64,
            "i128" => Type::I128,
            "isize" => Type::Isize,
            "u8" => Type::U8,
            "u16" => Type::U16,
            "u32" => Type::U32,
            "u64" => Type::U64,
            "u128" => Type::U128,
            "usize" => Type::Usize,
            "f32" => Type::F32,
            "f64" => Type::F64,
            "bool" => Type::Bool,
            "char" => Type::Char,
            "string" => Type::Str,
            "Writer" => Type::Writer,
            "void" => Type::Void,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Type::I8 => "i8",
            Type::I16 => "i16",
            Type::I32 => "i32",
            Type::I64 => "i64",
            Type::I128 => "i128",
            Type::Isize => "isize",
            Type::U8 => "u8",
            Type::U16 => "u16",
            Type::U32 => "u32",
            Type::U64 => "u64",
            Type::U128 => "u128",
            Type::Usize => "usize",
            Type::F32 => "f32",
            Type::F64 => "f64",
            Type::Bool => "bool",
            Type::Char => "char",
            Type::Str => "string",
            Type::Writer => "Writer",
            Type::Void => "void",
            Type::Func(_) => "function",
            Type::Closure(_) => "closure",
            Type::Struct(_) => "struct",
            Type::Enum(_) => "enum",
            Type::Tuple(_) => "tuple",
            Type::Result(_) => "Result",
            Type::Array(_) => "array",
            Type::Slice(_) => "slice",
            Type::Ptr(_) => "pointer",
            Type::Borrow(_) | Type::Ref(_) => "borrow",
            Type::Param(_) => "type parameter",
            Type::Unknown => "{unknown}",
        }
    }

    pub fn is_signed_int(self) -> bool {
        matches!(
            self,
            Type::I8 | Type::I16 | Type::I32 | Type::I64 | Type::I128 | Type::Isize
        )
    }

    pub fn is_unsigned_int(self) -> bool {
        matches!(
            self,
            Type::U8 | Type::U16 | Type::U32 | Type::U64 | Type::U128 | Type::Usize
        )
    }

    pub fn is_int(self) -> bool {
        self.is_signed_int() || self.is_unsigned_int()
    }

    pub fn is_float(self) -> bool {
        matches!(self, Type::F32 | Type::F64)
    }

    pub fn is_numeric(self) -> bool {
        self.is_int() || self.is_float()
    }

    /// Copy types are copied; all others are borrowed by default and moved with `own`.
    pub fn is_copy(self) -> bool {
        match self {
            Type::Writer => false,
            Type::Struct(id) => struct_is_copy(id),
            Type::Enum(id) => enum_is_copy(id),
            Type::Tuple(id) => tuple_elems(id).iter().all(|t| t.is_copy()),
            Type::Result(id) => {
                let (ok, err) = result_types(id);
                ok.is_copy() && err.is_copy()
            }
            // An array is copied when its elements are (like a copy struct).
            Type::Array(id) => array_info(id).0.is_copy(),
            // A slice only borrows.
            Type::Slice(_) => false,
            // A kept borrow is copied when it only reads (like Rust's `&T`), not when it may change.
            Type::Borrow(id) => !borrow_info(id).1,
            Type::Ref(id) => !ref_info(id).1,
            // A type parameter is copied only when it must be `Copy`.
            Type::Param(id) => param_bounds(id).iter().any(|b| b == "std::core::Copy"),
            // Copied when everything it keeps is (like in Rust); a borrow for changing is not.
            Type::Closure(id) => closure(id).captures.iter().all(|c| match c.mode {
                Capture::Ref => true,
                Capture::Mut => false,
                Capture::Value => c.ty.is_copy() || c.ty.reference == RefKind::Shared,
            }),
            _ => true,
        }
    }

    /// Range of a signed integer type. `isize` is 64-bit.
    pub fn signed_bounds(self) -> (i128, i128) {
        match self {
            Type::I8 => (i8::MIN as i128, i8::MAX as i128),
            Type::I16 => (i16::MIN as i128, i16::MAX as i128),
            Type::I32 => (i32::MIN as i128, i32::MAX as i128),
            Type::I64 | Type::Isize => (i64::MIN as i128, i64::MAX as i128),
            Type::I128 => (i128::MIN, i128::MAX),
            _ => panic!("signed_bounds called on {self}"),
        }
    }

    /// Maximum of an unsigned integer type. `usize` is 64-bit.
    pub fn unsigned_max(self) -> u128 {
        match self {
            Type::U8 => u8::MAX as u128,
            Type::U16 => u16::MAX as u128,
            Type::U32 => u32::MAX as u128,
            Type::U64 | Type::Usize => u64::MAX as u128,
            Type::U128 => u128::MAX,
            _ => panic!("unsigned_max called on {self}"),
        }
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Type::Func(id) => {
                let (params, ret) = fn_sig(*id);
                let params: Vec<String> = params.iter().map(|p| p.param_string()).collect();
                let ret = match ret.reference {
                    RefKind::None if !ret.base.is_copy() => format!("own {}", ret.base),
                    RefKind::None | RefKind::Shared => ret.base.to_string(),
                    RefKind::Mut => format!("mut {}", ret.base),
                };
                let abi = if fn_is_c(*id) { "extern \"C\" " } else { "" };
                write!(f, "{abi}{ret} fn({})", params.join(", "))
            }
            Type::Closure(id) => write!(f, "closure {}", closure(*id).sig),
            Type::Struct(id) => f.write_str(&struct_name(*id)),
            Type::Enum(id) => f.write_str(&enum_name(*id)),
            Type::Tuple(id) => {
                let elems: Vec<String> = tuple_elems(*id).iter().map(|t| t.to_string()).collect();
                write!(f, "({})", elems.join(", "))
            }
            Type::Result(id) => {
                let (ok, err) = result_types(*id);
                write!(f, "Result<{ok}, {err}>")
            }
            Type::Array(_) | Type::Slice(_) => {
                // `i32[2][3]`: the element type, then the lengths from outside in.
                let mut dims = String::new();
                let mut t = *self;
                loop {
                    match t {
                        Type::Array(id) => {
                            let (elem, len) = array_info(id);
                            match len_param(len) {
                                Some(c) => dims.push_str(&format!("[{}]", const_param(c).0)),
                                None => dims.push_str(&format!("[{len}]")),
                            }
                            t = elem;
                        }
                        Type::Slice(id) => {
                            dims.push_str("[]");
                            t = slice_elem(id);
                        }
                        _ => break,
                    }
                }
                if matches!(t, Type::Ptr(_) | Type::Ref(_)) {
                    write!(f, "({t}){dims}")
                } else {
                    write!(f, "{t}{dims}")
                }
            }
            // `*const i32` (read only), `*mut i32` (data may be written
            // through it). Whether the pointer itself may change belongs to
            // the variable (`mut *const i32 p`), not to the type.
            Type::Ptr(id) => {
                let (elem, writable) = ptr_info(*id);
                write!(f, "*{} {elem}", if writable { "mut" } else { "const" })
            }
            Type::Ref(id) => {
                let (elem, mutable) = ref_info(*id);
                write!(f, "&{}{elem}", if mutable { "mut " } else { "" })
            }
            Type::Param(id) => f.write_str(&param_name(*id)),
            Type::Borrow(id) => {
                let (t, m) = borrow_info(*id);
                if m {
                    write!(f, "mut {t}")
                } else {
                    write!(f, "{t}")
                }
            }
            _ => f.write_str(self.name()),
        }
    }
}

thread_local! {
    /// Signatures of function types (and whether it is a C function, `extern "C"`).
    /// Equal signatures share one entry, so two function types are equal exactly
    /// when their `Type::Func` numbers are equal.
    static FN_TYPES: RefCell<Vec<(Vec<Ty>, Ty, bool)>> = const { RefCell::new(Vec::new()) };
}

/// Returns the type of (Flint) functions with these parameters and return type.
pub fn intern_fn(params: Vec<Ty>, ret: Ty) -> Type {
    intern_fn_abi(params, ret, false)
}

/// Like `intern_fn`; `c`: a C function type (`extern "C" i32 fn(i32)`).
pub fn intern_fn_abi(params: Vec<Ty>, ret: Ty, c: bool) -> Type {
    FN_TYPES.with(|table| {
        let mut table = table.borrow_mut();
        if let Some(i) = table.iter().position(|(p, r, k)| *p == params && *r == ret && *k == c) {
            return Type::Func(i);
        }
        table.push((params, ret, c));
        Type::Func(table.len() - 1)
    })
}

/// The traits of what can be called, from the one that asks for most: `Fn` (called
/// any number of times, changes nothing), `FnMut` (may change what it uses),
/// `FnOnce` (called once: it gives something away).
pub const FN_TRAITS: [&str; 3] = ["std::core::Fn", "std::core::FnMut", "std::core::FnOnce"];

/// The place in [`FN_TRAITS`] of a function trait.
pub fn fn_trait(tr: &str) -> Option<usize> {
    FN_TRAITS.iter().position(|t| *t == tr)
}

/// How a closure keeps a variable it uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capture {
    /// Borrowed for reading.
    Ref,
    /// Borrowed for changing.
    Mut,
    /// Given away to the closure (or copied into it).
    Value,
}

#[derive(Debug, Clone)]
pub struct Captured {
    /// As it is written (`p.pos`).
    pub name: String,
    /// Its name in the body of the lambda.
    pub key: String,
    pub ty: Ty,
    pub mode: Capture,
}

/// What the checker found out about a closure.
#[derive(Debug, Clone)]
pub struct Closure {
    /// Its function type, without the variables it uses.
    pub sig: Type,
    pub captures: Vec<Captured>,
    /// The first of [`FN_TRAITS`] it has (it has the ones after it too).
    pub kind: usize,
    /// The result may borrow what the closure keeps.
    pub lends: bool,
}

/// A place in the source, and the closure written there.
type ClosureEntry = ((usize, usize), Closure);

thread_local! {
    static CLOSURES: RefCell<Vec<ClosureEntry>> = const { RefCell::new(Vec::new()) };
}

/// The type of the closure written at `at`.
pub fn intern_closure(at: (usize, usize), c: Closure) -> Type {
    CLOSURES.with(|table| {
        let mut table = table.borrow_mut();
        match table.iter().position(|(k, _)| *k == at) {
            Some(i) => {
                table[i].1 = c;
                Type::Closure(i)
            }
            None => {
                table.push((at, c));
                Type::Closure(table.len() - 1)
            }
        }
    })
}

pub fn closure(id: usize) -> Closure {
    CLOSURES.with(|table| table.borrow()[id].1.clone())
}

/// A function or a closure: its place in [`FN_TRAITS`] and its function type.
/// (A C function is no such value: it can be called only inside `unsafe`.)
pub fn callable(t: Type) -> Option<(usize, Type)> {
    match t {
        Type::Func(id) if !fn_is_c(id) => Some((0, t)),
        Type::Closure(id) => {
            let c = closure(id);
            Some((c.kind, c.sig))
        }
        _ => None,
    }
}

thread_local! {
    /// Element types of tuple types; equal tuples share one entry.
    static TUPLES: RefCell<Vec<Vec<Type>>> = const { RefCell::new(Vec::new()) };
    /// Value and error types of `Result` types; equal ones share one entry.
    static RESULTS: RefCell<Vec<(Type, Type)>> = const { RefCell::new(Vec::new()) };
}

/// Returns the tuple type with these element types.
pub fn intern_tuple(elems: Vec<Type>) -> Type {
    TUPLES.with(|table| {
        let mut table = table.borrow_mut();
        if let Some(i) = table.iter().position(|e| *e == elems) {
            return Type::Tuple(i);
        }
        table.push(elems);
        Type::Tuple(table.len() - 1)
    })
}

pub fn tuple_elems(id: usize) -> Vec<Type> {
    TUPLES.with(|table| table.borrow()[id].clone())
}

/// Returns the type `Result<ok, err>`.
pub fn intern_result(ok: Type, err: Type) -> Type {
    RESULTS.with(|table| {
        let mut table = table.borrow_mut();
        if let Some(i) = table.iter().position(|e| *e == (ok, err)) {
            return Type::Result(i);
        }
        table.push((ok, err));
        Type::Result(table.len() - 1)
    })
}

pub fn result_types(id: usize) -> (Type, Type) {
    RESULTS.with(|table| table.borrow()[id])
}

thread_local! {
    /// Element type and length of array types; equal ones share one entry.
    static ARRAYS: RefCell<Vec<(Type, usize)>> = const { RefCell::new(Vec::new()) };
    /// Element types of slice types.
    static SLICES: RefCell<Vec<Type>> = const { RefCell::new(Vec::new()) };
}

/// Returns the type `elem[len]`.
pub fn intern_array(elem: Type, len: usize) -> Type {
    ARRAYS.with(|table| {
        let mut table = table.borrow_mut();
        if let Some(i) = table.iter().position(|e| *e == (elem, len)) {
            return Type::Array(i);
        }
        table.push((elem, len));
        Type::Array(table.len() - 1)
    })
}

/// Element type and length of an array type.
pub fn array_info(id: usize) -> (Type, usize) {
    ARRAYS.with(|table| table.borrow()[id])
}

/// Returns the slice type `elem[]`.
pub fn intern_slice(elem: Type) -> Type {
    SLICES.with(|table| {
        let mut table = table.borrow_mut();
        if let Some(i) = table.iter().position(|e| *e == elem) {
            return Type::Slice(i);
        }
        table.push(elem);
        Type::Slice(table.len() - 1)
    })
}

pub fn slice_elem(id: usize) -> Type {
    SLICES.with(|table| table.borrow()[id])
}

impl Type {
    /// The element type of an array or a slice.
    pub fn elem(self) -> Option<Type> {
        match self {
            Type::Array(id) => Some(array_info(id).0),
            Type::Slice(id) => Some(slice_elem(id)),
            _ => None,
        }
    }

    /// Whether a value of this type holds a slice somewhere (slices cannot be stored).
    pub fn has_slice(self) -> bool {
        match self {
            Type::Slice(_) => true,
            Type::Array(id) => array_info(id).0.has_slice(),
            Type::Tuple(id) => tuple_elems(id).iter().any(|t| t.has_slice()),
            Type::Result(id) => {
                let (ok, err) = result_types(id);
                ok.has_slice() || err.has_slice()
            }
            _ => false,
        }
    }
}

thread_local! {
    /// Element type of pointer types and whether data may be written through them.
    static PTRS: RefCell<Vec<(Type, bool)>> = const { RefCell::new(Vec::new()) };
}

/// Returns the pointer type `elem*` (`writable`: data may be written through it).
pub fn intern_ptr(elem: Type, writable: bool) -> Type {
    PTRS.with(|table| {
        let mut table = table.borrow_mut();
        if let Some(i) = table.iter().position(|e| *e == (elem, writable)) {
            return Type::Ptr(i);
        }
        table.push((elem, writable));
        Type::Ptr(table.len() - 1)
    })
}

thread_local! {
    /// The borrowed type of `Type::Borrow` and whether it is lent for changing.
    static BORROWS: RefCell<Vec<(Type, bool)>> = const { RefCell::new(Vec::new()) };
}

/// A borrow of `t` kept in a value (`mutable`: lent for changing).
pub fn intern_borrow(t: Type, mutable: bool) -> Type {
    // A read borrow of a copied type is just a copy (`Option<i32>`), as everywhere
    // in Flint: numbers are never borrowed for reading.
    if !mutable && t.is_copy() && !matches!(t, Type::Unknown) {
        return t;
    }
    BORROWS.with(|table| {
        let mut table = table.borrow_mut();
        if let Some(i) = table.iter().position(|e| *e == (t, mutable)) {
            return Type::Borrow(i);
        }
        table.push((t, mutable));
        Type::Borrow(table.len() - 1)
    })
}

/// The borrowed type of `Type::Borrow` and whether it is lent for changing.
pub fn borrow_info(id: usize) -> (Type, bool) {
    BORROWS.with(|table| table.borrow()[id])
}

thread_local! {
    /// The borrowed type of `Type::Ref` and whether the value may be written through it.
    static REFS: RefCell<Vec<(Type, bool)>> = const { RefCell::new(Vec::new()) };
}

/// The type `&t` / `&mut t`.
pub fn intern_ref(t: Type, mutable: bool) -> Type {
    REFS.with(|table| {
        let mut table = table.borrow_mut();
        if let Some(i) = table.iter().position(|e| *e == (t, mutable)) {
            return Type::Ref(i);
        }
        table.push((t, mutable));
        Type::Ref(table.len() - 1)
    })
}

pub fn ref_info(id: usize) -> (Type, bool) {
    REFS.with(|table| table.borrow()[id])
}

/// Whether `&t` can be written: `t` is copied, or it is generic and may turn out
/// to be (`T`, `Option<T>`). Structs and other values that are not copied are
/// borrowed without a type of their own (`mut x`).
pub fn may_be_copy(t: Type) -> bool {
    match t {
        Type::Unknown | Type::Param(_) => true,
        t if t.is_copy() => true,
        Type::Tuple(id) => tuple_elems(id).into_iter().all(may_be_copy),
        Type::Array(id) => may_be_copy(array_info(id).0),
        Type::Enum(id) => {
            let args = enum_instance_of(id).map(|i| i.1).unwrap_or_default();
            args.iter().any(|a| matches!(a, GArg::Type(x) if holds_param(*x))) && enum_payloads(id).into_iter().all(may_be_copy)
        }
        // `&mut &mut i32`
        Type::Ref(_) => true,
        _ => false,
    }
}

/// Whether two instances of an enum differ only in how the same borrow is
/// written: `Option<&mut Player>` and the result of a `mut Option<Player> fn`.
fn same_borrows(a: usize, b: usize) -> bool {
    let borrow = |t: Type| match t {
        Type::Borrow(id) => Some(borrow_info(id)),
        t => t.amp(),
    };
    let (Some((ta, x)), Some((tb, y))) = (enum_instance_of(a), enum_instance_of(b)) else { return false };
    ta == tb
        && x.len() == y.len()
        && x.iter().zip(&y).all(|(x, y)| match (x, y) {
            (GArg::Type(p), GArg::Type(q)) if p != q => match (borrow(*p), borrow(*q)) {
                (Some((p, wp)), Some((q, wq))) => p == q && (wp || !wq),
                _ => false,
            },
            _ => x == y,
        })
}

/// Whether `t` is a tuple or an enum (`Option<&mut T>`) that is not copied only
/// because of a borrow `&mut T` in it: a function gives such a value itself.
pub fn lends(t: Type) -> bool {
    fn parts(t: Type) -> Option<Vec<Type>> {
        match t {
            Type::Tuple(id) => Some(tuple_elems(id)),
            Type::Enum(id) => Some(enum_payloads(id)),
            Type::Result(id) => Some(vec![result_types(id).0, result_types(id).1]),
            _ => None,
        }
    }
    !t.is_copy() && parts(t).is_some_and(|p| p.into_iter().all(|x| x.is_copy() || matches!(x, Type::Ref(_)) || lends(x)))
}

/// Whether a type parameter occurs in `t`.
fn holds_param(t: Type) -> bool {
    let (mut types, mut lens) = (Vec::new(), Vec::new());
    params_in(t, &mut types, &mut lens);
    !types.is_empty()
}

/// Element type of a pointer type and whether data may be written through it.
pub fn ptr_info(id: usize) -> (Type, bool) {
    PTRS.with(|table| table.borrow()[id])
}

impl Type {
    /// For a pointer type: its element type and whether it is writable.
    pub fn ptr(self) -> Option<(Type, bool)> {
        match self {
            Type::Ptr(id) => Some(ptr_info(id)),
            _ => None,
        }
    }

    /// For a borrow `&T` / `&mut T`: `T` and whether it may be written.
    pub fn amp(self) -> Option<(Type, bool)> {
        match self {
            Type::Ref(id) => Some(ref_info(id)),
            _ => None,
        }
    }

    /// Whether two types are the same, except that a writable pointer may be
    /// used where a read-only one is expected. A borrow `&mut T` may be used as `&T`,
    /// and any borrow as a raw pointer to the same type (like in Rust).
    pub fn fits_into(self, expected: Type) -> bool {
        if self == expected {
            return true;
        }
        if let Some((a, wa)) = self.amp() {
            return expected.amp().or(expected.ptr()).is_some_and(|(b, wb)| a == b && (wa || !wb));
        }
        if let (Type::Enum(a), Type::Enum(b)) = (self, expected) {
            return same_borrows(a, b);
        }
        match (self.ptr(), expected.ptr()) {
            (Some((a, wa)), Some((b, wb))) => (a == b || (!wb && a.fits_into(b))) && (wa || !wb),
            _ => false,
        }
    }

    /// Size in bytes as on a real machine (pointers 8 bytes); `None` when the
    /// interpreter does not know it (structs, enums, text).
    pub fn byte_size(self) -> Option<u64> {
        Some(match self {
            Type::I8 | Type::U8 | Type::Bool => 1,
            Type::I16 | Type::U16 => 2,
            Type::I32 | Type::U32 | Type::F32 | Type::Char => 4,
            // `&T[]`: the address and the length.
            Type::Ref(id) if matches!(ref_info(id).0, Type::Slice(_)) => 16,
            Type::I64 | Type::U64 | Type::F64 | Type::Isize | Type::Usize | Type::Ptr(_) | Type::Borrow(_) | Type::Ref(_) => 8,
            Type::I128 | Type::U128 => 16,
            Type::Array(id) => {
                let (e, n) = array_info(id);
                if len_param(n).is_some() {
                    return None;
                }
                e.byte_size()? * n as u64
            }
            _ => return None,
        })
    }
}

thread_local! {
    /// Name and `copy` flag of every declared struct.
    static STRUCTS: RefCell<Vec<(String, bool)>> = const { RefCell::new(Vec::new()) };
}

/// Registers a struct type and returns its number for `Type::Struct`.
pub fn register_struct(name: &str, copy: bool) -> usize {
    STRUCTS.with(|table| {
        let mut table = table.borrow_mut();
        table.push((name.to_string(), copy));
        table.len() - 1
    })
}

thread_local! {
    /// The structs marked `#[packed]` (also instances of generic ones).
    static PACKED: RefCell<crate::tables::HashSet<usize>> = RefCell::new(crate::tables::HashSet::default());
}

pub fn set_packed(id: usize) {
    PACKED.with(|t| t.borrow_mut().insert(id));
}

pub fn is_packed(id: usize) -> bool {
    PACKED.with(|t| t.borrow().contains(&id))
}

thread_local! {
    /// The structs declared with `union` (also instances of generic ones).
    static UNIONS: RefCell<crate::tables::HashSet<usize>> = RefCell::new(crate::tables::HashSet::default());
}

pub fn set_union(id: usize) {
    UNIONS.with(|t| t.borrow_mut().insert(id));
}

pub fn is_union(id: usize) -> bool {
    UNIONS.with(|t| t.borrow().contains(&id))
}

/// Whether a value of type `t` certainly needs no cleaning up, so it may be a
/// field of a union (Rust: `Copy`, references and `ManuallyDrop`). Here a type
/// says so itself with `impl NoDrop`; the compiler knows no type by name.
pub fn union_part(t: Type) -> bool {
    match t {
        Type::Unknown | Type::Str | Type::Slice(_) | Type::Borrow(_) | Type::Ref(_) => true,
        _ if t.is_copy() => true,
        Type::Array(id) => union_part(array_info(id).0),
        Type::Tuple(id) => tuple_elems(id).into_iter().all(union_part),
        _ => implements(t, "std::core::NoDrop"),
    }
}

thread_local! {
    /// `#[align(N)]` of structs (also instances of generic ones) and enums.
    static ALIGN: RefCell<crate::tables::HashMap<Type, u64>> = RefCell::new(crate::tables::HashMap::default());
}

/// Sets `#[align(n)]` of a `Type::Struct` or `Type::Enum`.
pub fn set_align(t: Type, n: u64) {
    ALIGN.with(|m| m.borrow_mut().insert(t, n));
}

pub fn align_attr(t: Type) -> Option<u64> {
    ALIGN.with(|m| m.borrow().get(&t).copied())
}

/// The type with `#[align(N)]` that `t` is or stores (also in a part of a part).
pub fn aligned_part(t: Type) -> Option<Type> {
    if align_attr(t).is_some() {
        return Some(t);
    }
    match t {
        Type::Array(id) => aligned_part(array_info(id).0),
        Type::Tuple(id) => tuple_elems(id).into_iter().find_map(aligned_part),
        Type::Struct(id) => struct_fields(id).into_iter().find_map(aligned_part),
        Type::Enum(id) => enum_payloads(id).into_iter().find_map(aligned_part),
        Type::Result(id) => {
            let (a, b) = result_types(id);
            aligned_part(a).or_else(|| aligned_part(b))
        }
        _ => None,
    }
}

/// Size and alignment of a value in a compiled 64-bit program; `None` for a type
/// parameter. (Only for `--heap-limit` and the statistics of the interpreter.)
pub fn size_and_align(t: Type) -> Option<(u64, u64)> {
    // One part after the other, as compiled code stores them.
    let row = |parts: &mut dyn Iterator<Item = Type>, tag: u64, packed: bool| {
        let (mut size, mut align) = (tag, tag.max(1));
        for p in parts {
            let (s, a) = size_and_align(p)?;
            let a = if packed { 1 } else { a };
            size = size.next_multiple_of(a) + s;
            align = align.max(a);
        }
        Some((size, align))
    };
    let (size, align) = match t {
        Type::Void => (0, 1),
        Type::Str | Type::Slice(_) => (16, 8),
        Type::Ref(id) if matches!(ref_info(id).0, Type::Slice(_)) => (16, 8),
        Type::Func(_) => (8, 8),
        Type::Writer => (24, 8),
        Type::Array(id) if len_param(array_info(id).1).is_none() => {
            let (e, n) = array_info(id);
            let (s, a) = size_and_align(e)?;
            (s * n as u64, a)
        }
        Type::Tuple(id) => row(&mut tuple_elems(id).into_iter(), 0, false)?,
        Type::Struct(id) if is_union(id) => {
            let (mut size, mut align) = (0, 1);
            for f in struct_fields(id) {
                let (s, a) = size_and_align(f)?;
                size = size.max(s);
                align = align.max(if is_packed(id) { 1 } else { a });
            }
            (size, align)
        }
        Type::Struct(id) => row(&mut struct_fields(id).into_iter(), 0, is_packed(id))?,
        Type::Closure(id) => {
            let part = |c: Captured| if c.mode != Capture::Value || c.ty.is_ref() { Type::Func(0) } else { c.ty.base };
            row(&mut closure(id).captures.into_iter().map(part), 0, false)?
        }
        Type::Enum(id) => row(&mut enum_payloads(id).into_iter(), 4, false)?,
        Type::Result(id) => {
            let (a, b) = result_types(id);
            row(&mut [a, b].into_iter(), 1, false)?
        }
        _ => {
            let n = t.byte_size()?;
            (n, n.max(1))
        }
    };
    let align = align.max(align_attr(t).unwrap_or(1));
    Some((size.next_multiple_of(align), align))
}

/// Whether a value of type `t` needs an address divisible by more than 1, so
/// inside a packed struct it may lie at a wrong one. A type parameter may be
/// any type, so it does.
pub fn needs_alignment(t: Type) -> bool {
    match t {
        Type::I8 | Type::U8 | Type::Bool | Type::Void | Type::Unknown => false,
        _ if align_attr(t).is_some_and(|n| n > 1) => true,
        Type::Array(id) => needs_alignment(array_info(id).0),
        Type::Struct(id) => !is_packed(id) && struct_fields(id).into_iter().any(needs_alignment),
        _ => true,
    }
}

pub fn struct_name(id: usize) -> String {
    STRUCTS.with(|table| table.borrow()[id].0.clone())
}

pub fn struct_is_copy(id: usize) -> bool {
    STRUCTS.with(|table| table.borrow()[id].1)
}

thread_local! {
    /// The types of the fields of every struct (set once they are known).
    static STRUCT_FIELDS: RefCell<crate::tables::HashMap<usize, Vec<Type>>> = RefCell::new(crate::tables::HashMap::default());
}

pub fn set_struct_fields(id: usize, types: Vec<Type>) {
    STRUCT_FIELDS.with(|t| t.borrow_mut().insert(id, types));
}

pub fn struct_fields(id: usize) -> Vec<Type> {
    STRUCT_FIELDS.with(|t| t.borrow().get(&id).cloned().unwrap_or_default())
}

thread_local! {
    /// Name, `copy` flag and the types of all data of every declared enum.
    static ENUMS: RefCell<Vec<(String, bool, Vec<Type>)>> = const { RefCell::new(Vec::new()) };
}

/// Registers an enum type and returns its number for `Type::Enum`. An enum
/// whose variants carry no data is always copied (like a number).
pub fn register_enum(name: &str, copy: bool) -> usize {
    ENUMS.with(|table| {
        let mut table = table.borrow_mut();
        table.push((name.to_string(), copy, Vec::new()));
        table.len() - 1
    })
}

/// Stores the types of the data the variants of an enum carry.
pub fn set_enum_payloads(id: usize, types: Vec<Type>) {
    ENUMS.with(|table| table.borrow_mut()[id].2 = types)
}

pub fn enum_name(id: usize) -> String {
    ENUMS.with(|table| table.borrow()[id].0.clone())
}

pub fn enum_is_copy(id: usize) -> bool {
    ENUMS.with(|table| table.borrow()[id].1)
}

/// The types of all data carried by the variants of an enum.
pub fn enum_payloads(id: usize) -> Vec<Type> {
    ENUMS.with(|table| table.borrow()[id].2.clone())
}

/// Parameters and return type of a function type.
pub fn fn_sig(id: usize) -> (Vec<Ty>, Ty) {
    FN_TYPES.with(|table| {
        let (p, r, _) = &table.borrow()[id];
        (p.clone(), *r)
    })
}

/// Whether a function type is a C function type (`extern "C" ... fn(...)`).
pub fn fn_is_c(id: usize) -> bool {
    FN_TYPES.with(|table| table.borrow()[id].2)
}

/// Whether a value is owned or borrowed. In the source a borrow is never part of a
/// type: it comes from the parameter mode (`T x`, `mut T x`) or from the binding
/// (`v := list`, `v := mut list`), and from the return type (`T fn` borrows,
/// `own T fn` gives a new value, `mut T fn` lends for changing).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RefKind {
    None,
    Shared,
    Mut,
}

/// A full type: a built-in type, possibly borrowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ty {
    pub base: Type,
    pub reference: RefKind,
}

impl Ty {
    pub fn value(base: Type) -> Ty {
        Ty {
            base,
            reference: RefKind::None,
        }
    }

    pub fn unknown() -> Ty {
        Ty::value(Type::Unknown)
    }

    pub fn is_unknown(self) -> bool {
        self.base == Type::Unknown
    }

    pub fn is_ref(self) -> bool {
        self.reference != RefKind::None
    }

    pub fn is_copy(self) -> bool {
        self.base.is_copy()
    }

    /// The type as a parameter is written: `T`, `mut T` or `own T`.
    pub fn param_string(self) -> String {
        match self.reference {
            RefKind::Shared => self.base.to_string(),
            RefKind::Mut => format!("mut {}", self.base),
            RefKind::None if self.base.is_copy() => self.base.to_string(),
            RefKind::None => format!("own {}", self.base),
        }
    }
}

/// Types are shown as written in a declaration; whether a value is borrowed is
/// explained by the messages themselves.
impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.base)
    }
}

/// Parses an integer literal as written in the source (`1_000`, `0xFF`, `0b1010`, `0o17`).
pub fn parse_int_literal(text: &str) -> Option<u128> {
    let clean: String = text.chars().filter(|c| *c != '_').collect();
    if let Some(hex) = clean.strip_prefix("0x") {
        u128::from_str_radix(hex, 16).ok()
    } else if let Some(bin) = clean.strip_prefix("0b") {
        u128::from_str_radix(bin, 2).ok()
    } else if let Some(oct) = clean.strip_prefix("0o") {
        u128::from_str_radix(oct, 8).ok()
    } else {
        clean.parse().ok()
    }
}

/// Parses a float literal as written in the source.
pub fn parse_float_literal(text: &str) -> f64 {
    let clean: String = text.chars().filter(|c| *c != '_').collect();
    clean.parse().unwrap_or(0.0)
}

// ----- generics -------------------------------------------------------------

thread_local! {
    /// Name and required traits (`where T : ...`) of every type parameter.
    static PARAMS: RefCell<Vec<(String, Vec<String>)>> = const { RefCell::new(Vec::new()) };
    /// Name and number type of every constant parameter (`i32 N`).
    static CONSTS: RefCell<Vec<(String, Type)>> = const { RefCell::new(Vec::new()) };
    /// For every struct made from a generic struct (`Pair<i32, string>`): the
    /// struct it was made from (its template) and the arguments.
    static INSTANCES: RefCell<crate::tables::HashMap<usize, (usize, Vec<GArg>)>> = RefCell::new(crate::tables::HashMap::default());
    /// `impl Trait for Struct` declarations: the trait, the struct (template) and,
    /// for every argument of a generic struct, the traits it must have for the
    /// impl to apply (`impl<T> Printable for Box<T> where T : Printable`).
    /// They are kept by the trait and the key, because they are asked for all the time.
    static IMPL_RULES: RefCell<HashMap<String, HashMap<usize, Rc<Vec<Vec<Vec<String>>>>>>> = RefCell::new(HashMap::default());
    /// For every enum made from a generic enum (`Option<i32>`): the enum it was
    /// made from (its template) and the arguments.
    static ENUM_INSTANCES: RefCell<crate::tables::HashMap<usize, (usize, Vec<GArg>)>> = RefCell::new(crate::tables::HashMap::default());
}

/// Numbers of enums in keys shared with structs (methods, impls) start here,
/// so a struct and an enum never get the same key.
pub const ENUM_KEY: usize = 1 << 48;
/// Keys of the built-in types that may get trait impls (`impl Index<Range> for string`).
pub const BUILTIN_KEY: usize = 1 << 49;

/// Keys of slice types that got trait impls (`impl AsBytes for u8[]`), by the slice's number.
pub const SLICE_KEY: usize = 1 << 50;

/// The key of all fixed arrays (`impl<T, usize N> Trait for T[N]`); their
/// arguments are the element type and the length.
pub const ARRAY_KEY: usize = 1 << 51;
/// The key of `impl<T> Trait for T` (a "blanket" impl for every type that fits its bounds).
pub const BLANKET_KEY: usize = 1 << 52;
/// The key of `impl<T> ... T[]`: every slice, with its element type as the argument.
/// (`impl MyTrait for u8[]` has the key of that one slice type, `SLICE_KEY + id`.)
pub const SLICES_KEY: usize = 1 << 53;

/// Keys of tuple types written in impls (`(string, u16)`, `(A, B)`), by their number
/// in `TUPLE_TARGETS`.
pub const TUPLE_KEY: usize = 1 << 54;

thread_local! {
    /// The tuple types of impls, each with its parameters (`(A, u16)` with `A`).
    /// Types that differ only in the names of the parameters share one entry.
    static TUPLE_TARGETS: RefCell<Vec<(Type, Vec<GArg>)>> = const { RefCell::new(Vec::new()) };
}

/// The key of the tuple type of an impl, and the impl's parameters in the
/// order in which `keys_and_args` gives their values.
pub fn tuple_target(t: Type, params: &[GArg]) -> (usize, Vec<GArg>) {
    let entries = TUPLE_TARGETS.with(|x| x.borrow().clone());
    for (i, (pat, ps)) in entries.iter().enumerate() {
        // The same type up to names: each one is a case of the other.
        if let (Some(args), Some(_)) = (match_type(*pat, t, ps), match_type(t, *pat, params)) {
            return (TUPLE_KEY + i, args);
        }
    }
    TUPLE_TARGETS.with(|x| {
        let mut x = x.borrow_mut();
        x.push((t, params.to_vec()));
        (TUPLE_KEY + x.len() - 1, params.to_vec())
    })
}

/// The values of `params` for which the type `pat` is exactly `t`
/// (`(A, u16)` is `(string, u16)` with `A` = `string`), if there are any.
pub fn match_type(pat: Type, t: Type, params: &[GArg]) -> Option<Vec<GArg>> {
    let mut found = vec![None; params.len()];
    if !match_into(pat, t, params, &mut found) {
        return None;
    }
    found.into_iter().collect()
}

/// `match_type` of several types at once.
pub fn match_types(pats: &[Type], ts: &[Type], params: &[GArg]) -> Option<Vec<GArg>> {
    let mut found = vec![None; params.len()];
    let ok = pats.len() == ts.len() && pats.iter().zip(ts).all(|(p, t)| match_into(*p, *t, params, &mut found));
    if ok { found.into_iter().collect() } else { None }
}

fn match_into(pat: Type, t: Type, params: &[GArg], found: &mut Vec<Option<GArg>>) -> bool {
    let bind = |p: GArg, v: GArg, found: &mut Vec<Option<GArg>>| {
        params.iter().position(|x| *x == p).map(|i| match found[i] {
            Some(old) => old == v,
            None => {
                found[i] = Some(v);
                true
            }
        })
    };
    if let Some(ok) = bind(GArg::Type(pat), GArg::Type(t), found) {
        return ok;
    }
    let len = |a: usize, b: usize, found: &mut Vec<Option<GArg>>| bind(GArg::Len(a), GArg::Len(b), found).unwrap_or(a == b);
    let args = |a: Vec<GArg>, b: Vec<GArg>, found: &mut Vec<Option<GArg>>| {
        a.len() == b.len()
            && a.into_iter().zip(b).all(|(x, y)| match (x, y) {
                (GArg::Type(x), GArg::Type(y)) => match_into(x, y, params, found),
                (GArg::Len(x), GArg::Len(y)) => len(x, y, found),
                _ => false,
            })
    };
    match type_parts(pat, t) {
        Some((a, b)) => args(a, b, found),
        None => pat == t,
    }
}

/// The tuple type of an impl as the interpreter compares it with the name of a type
/// (`(std::heap::List<i32>, u8)`) or, when that is not known, with a value.
#[derive(Clone, Debug)]
pub enum Shape {
    /// A parameter of the impl.
    Param(String),
    Tuple(Vec<Shape>),
    /// Elements, and the length or the name of its parameter.
    Array(Box<Shape>, Result<usize, String>),
    /// A type by its name (`std::heap::List`) and its arguments.
    Named(String, Vec<Shape>),
    /// A number among the arguments, or the name of its parameter.
    Len(Result<usize, String>),
    /// An address or a function, by its whole name.
    Address(String),
}

impl Shape {
    /// `params`: the names of the impl's parameters.
    pub fn of(t: Type, params: &[(String, GArg)]) -> Shape {
        let param = |a: GArg| params.iter().find(|p| p.1 == a).map(|p| p.0.clone());
        if let Some(n) = param(GArg::Type(t)) {
            return Shape::Param(n);
        }
        match t {
            Type::Tuple(id) => Shape::Tuple(tuple_elems(id).into_iter().map(|e| Shape::of(e, params)).collect()),
            Type::Array(id) => {
                let (e, n) = array_info(id);
                Shape::Array(Box::new(Shape::of(e, params)), param(GArg::Len(n)).map_or(Ok(n), Err))
            }
            Type::Ptr(_) | Type::Ref(_) | Type::Func(_) => Shape::Address(t.to_string()),
            t => {
                let name = t.to_string();
                let args = match t {
                    Type::Struct(_) | Type::Enum(_) => key_and_args(t).map(|k| k.1).unwrap_or_default(),
                    Type::Result(id) => vec![GArg::Type(result_types(id).0), GArg::Type(result_types(id).1)],
                    _ => Vec::new(),
                };
                let args = args.into_iter().map(|a| match a {
                    GArg::Type(t) => Shape::of(t, params),
                    GArg::Len(n) => Shape::Len(param(a).map_or(Ok(n), Err)),
                });
                Shape::Named(name.split('<').next().unwrap_or(&name).to_string(), args.collect())
            }
        }
    }
}

/// The types inside two types of the same shape (`List<A>` and `List<i32>`: `[A]` and `[i32]`).
fn type_parts(a: Type, b: Type) -> Option<(Vec<GArg>, Vec<GArg>)> {
    let types = |v: Vec<Type>| v.into_iter().map(GArg::Type).collect::<Vec<_>>();
    match (a, b) {
        (Type::Struct(x), Type::Struct(y)) => {
            let ((ta, a), (tb, b)) = (instance_of(x)?, instance_of(y)?);
            (ta == tb).then_some((a, b))
        }
        (Type::Enum(x), Type::Enum(y)) => {
            let ((ta, a), (tb, b)) = (enum_instance_of(x)?, enum_instance_of(y)?);
            (ta == tb).then_some((a, b))
        }
        (Type::Tuple(x), Type::Tuple(y)) => Some((types(tuple_elems(x)), types(tuple_elems(y)))),
        (Type::Result(x), Type::Result(y)) => {
            let ((a, b), (c, d)) = (result_types(x), result_types(y));
            Some((types(vec![a, b]), types(vec![c, d])))
        }
        (Type::Array(x), Type::Array(y)) => {
            let ((a, n), (b, m)) = (array_info(x), array_info(y));
            Some((vec![GArg::Type(a), GArg::Len(n)], vec![GArg::Type(b), GArg::Len(m)]))
        }
        (Type::Slice(x), Type::Slice(y)) => Some((types(vec![slice_elem(x)]), types(vec![slice_elem(y)]))),
        (Type::Ptr(x), Type::Ptr(y)) => {
            let ((a, w), (b, v)) = (ptr_info(x), ptr_info(y));
            (w == v).then(|| (types(vec![a]), types(vec![b])))
        }
        (Type::Ref(x), Type::Ref(y)) => {
            let ((a, w), (b, v)) = (ref_info(x), ref_info(y));
            (w == v).then(|| (types(vec![a]), types(vec![b])))
        }
        (Type::Borrow(x), Type::Borrow(y)) => {
            let ((a, w), (b, v)) = (borrow_info(x), borrow_info(y));
            (w == v).then(|| (types(vec![a]), types(vec![b])))
        }
        (Type::Func(x), Type::Func(y)) if fn_is_c(x) == fn_is_c(y) => {
            let ((p, r), (q, s)) = (fn_sig(x), fn_sig(y));
            let same = p.len() == q.len() && p.iter().chain([&r]).zip(q.iter().chain([&s])).all(|(a, b)| a.reference == b.reference);
            same.then(|| (types(p.iter().chain([&r]).map(|t| t.base).collect()), types(q.iter().chain([&s]).map(|t| t.base).collect())))
        }
        _ => None,
    }
}

/// Whether some type is a case of both lists of types (`(A, u16)` and `(string, B)`
/// are both `(string, u16)`): the type parameters in them stand for any type.
pub fn types_overlap(a: &[Type], b: &[Type]) -> bool {
    let mut found = Vec::new();
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| overlap(GArg::Type(*x), GArg::Type(*y), &mut found))
}

fn overlap(a: GArg, b: GArg, found: &mut Vec<(GArg, GArg)>) -> bool {
    let is_var = |x: GArg| match x {
        GArg::Type(t) => matches!(t, Type::Param(_)),
        GArg::Len(n) => len_param(n).is_some(),
    };
    let value = |mut x: GArg, found: &Vec<(GArg, GArg)>| {
        while let Some((_, v)) = found.iter().find(|(p, _)| *p == x) {
            x = *v;
        }
        x
    };
    let (a, b) = (value(a, found), value(b, found));
    if a == b {
        return true;
    }
    if is_var(a) || is_var(b) {
        let (p, v) = if is_var(a) { (a, b) } else { (b, a) };
        // `T` = `List<T>` has no answer.
        if let (GArg::Type(Type::Param(p)), GArg::Type(v)) = (p, v) {
            if mentions_through(v, p, found) {
                return false;
            }
        }
        found.push((p, v));
        return true;
    }
    match (a, b) {
        (GArg::Type(Type::Unknown), _) | (_, GArg::Type(Type::Unknown)) => true,
        (GArg::Type(x), GArg::Type(y)) => match type_parts(x, y) {
            Some((p, q)) => p.len() == q.len() && p.into_iter().zip(q).all(|(x, y)| overlap(x, y, found)),
            None => false,
        },
        _ => false,
    }
}

/// `mentions_param` that also looks into the values already found for other parameters.
fn mentions_through(t: Type, p: usize, found: &[(GArg, GArg)]) -> bool {
    mentions_param(t, p)
        || found.iter().any(|(q, v)| match (q, v) {
            (GArg::Type(Type::Param(q)), GArg::Type(v)) => *q != p && mentions_param(t, *q) && mentions_through(*v, p, found),
            _ => false,
        })
}

/// The built-in types an `impl Trait for ...` may name.
pub const IMPL_BUILTINS: [Type; 19] = [
    Type::I8, Type::I16, Type::I32, Type::I64, Type::I128, Type::Isize,
    Type::U8, Type::U16, Type::U32, Type::U64, Type::U128, Type::Usize,
    Type::F32, Type::F64, Type::Bool, Type::Char, Type::Str, Type::Writer,
    Type::Void,
];

/// The key of a struct or an enum (its template) in tables of methods and impls.
pub fn type_key(t: Type) -> Option<usize> {
    match t {
        Type::Struct(sid) => Some(instance_of(sid).map(|i| i.0).unwrap_or(sid)),
        Type::Enum(eid) => Some(ENUM_KEY + enum_instance_of(eid).map(|i| i.0).unwrap_or(eid)),
        Type::Slice(id) => Some(SLICE_KEY + id),
        Type::Array(_) => Some(ARRAY_KEY),
        t => IMPL_BUILTINS.iter().position(|b| *b == t).map(|i| BUILTIN_KEY + i),
    }
}

pub fn set_enum_instance(eid: usize, template: usize, args: Vec<GArg>) {
    ENUM_INSTANCES.with(|t| {
        t.borrow_mut().insert(eid, (template, args));
    })
}

/// The generic enum an enum was made from, and its arguments.
pub fn enum_instance_of(eid: usize) -> Option<(usize, Vec<GArg>)> {
    ENUM_INSTANCES.with(|t| t.borrow().get(&eid).cloned())
}

/// The template and arguments of a struct or an enum (`(itself, [])` when it is not generic).
pub fn key_and_args(t: Type) -> Option<(usize, Vec<GArg>)> {
    let key = type_key(t)?;
    let args = match t {
        Type::Array(id) => {
            let (e, n) = array_info(id);
            vec![GArg::Type(e), GArg::Len(n)]
        }
        Type::Struct(sid) => instance_of(sid).map(|i| i.1).unwrap_or_default(),
        Type::Enum(eid) => enum_instance_of(eid).map(|i| i.1).unwrap_or_default(),
        _ => Vec::new(),
    };
    Some((key, args))
}

/// Every key the methods and impls of a type may be under, the most exact
/// first: a slice `u8[]` has its own (`impl X for u8[]`) and the one of all
/// slices (`impl<T> X for T[]`), a tuple one for each tuple type of an impl
/// that it is a case of (`(string, u16)`, `(A, B)`); other types have one.
pub fn keys_and_args(t: Type) -> Vec<(usize, Vec<GArg>)> {
    let mut v: Vec<_> = key_and_args(t).into_iter().collect();
    if let Type::Slice(id) = t {
        v.push((SLICES_KEY, vec![GArg::Type(slice_elem(id))]));
    }
    if let Type::Tuple(_) | Type::Result(_) = t {
        let entries = TUPLE_TARGETS.with(|x| x.borrow().clone());
        v.extend(entries.iter().enumerate().filter_map(|(i, (pat, ps))| Some((TUPLE_KEY + i, match_type(*pat, t, ps)?))));
    }
    v
}

/// Whether a struct or an enum has the trait through an `impl ... for`.
pub fn has_impl(t: Type, tr: &str) -> bool {
    if has_rule(BLANKET_KEY, &[GArg::Type(t)], tr) {
        return true;
    }
    keys_and_args(t).iter().any(|(key, args)| has_rule(*key, args, tr))
}

/// The names of the type parameters and of the number parameters in `t`.
pub fn params_in(t: Type, types: &mut Vec<String>, lens: &mut Vec<String>) {
    let args = match t {
        Type::Param(p) => return types.push(param_name(p)),
        Type::Tuple(id) => tuple_elems(id).into_iter().map(GArg::Type).collect(),
        Type::Result(id) => vec![GArg::Type(result_types(id).0), GArg::Type(result_types(id).1)],
        Type::Slice(id) => vec![GArg::Type(slice_elem(id))],
        Type::Borrow(id) => vec![GArg::Type(borrow_info(id).0)],
        Type::Ref(id) => vec![GArg::Type(ref_info(id).0)],
        Type::Array(_) | Type::Struct(_) | Type::Enum(_) => key_and_args(t).map(|k| k.1).unwrap_or_default(),
        _ => Vec::new(),
    };
    for a in args {
        match a {
            GArg::Type(t) => params_in(t, types, lens),
            GArg::Len(n) => lens.extend(len_param(n).map(|c| const_param(c).0)),
        }
    }
}

/// Whether the type parameter `p` occurs in `t` (`Q`, `List<Q>`, `Q[]`).
pub fn mentions_param(t: Type, p: usize) -> bool {
    match t {
        Type::Param(q) => q == p,
        Type::Slice(id) => mentions_param(slice_elem(id), p),
        Type::Array(id) => mentions_param(array_info(id).0, p),
        Type::Tuple(id) => tuple_elems(id).into_iter().any(|e| mentions_param(e, p)),
        Type::Borrow(id) => mentions_param(borrow_info(id).0, p),
        Type::Ref(id) => mentions_param(ref_info(id).0, p),
        Type::Func(id) => {
            let (params, ret) = fn_sig(id);
            mentions_param(ret.base, p) || params.into_iter().any(|x| mentions_param(x.base, p))
        }
        Type::Struct(_) | Type::Enum(_) => key_and_args(t).is_some_and(|(_, args)| args.iter().any(|a| matches!(a, GArg::Type(x) if mentions_param(*x, p)))),
        _ => false,
    }
}

/// Whether the parameter `p` (of a type or a number) occurs in `t`.
pub fn mentions_arg(t: Type, p: GArg) -> bool {
    if GArg::Type(t) == p {
        return true;
    }
    match type_parts(t, t) {
        Some((parts, _)) => parts.into_iter().any(|a| match a {
            GArg::Type(x) => mentions_arg(x, p),
            GArg::Len(_) => a == p,
        }),
        None => false,
    }
}

/// Whether a blanket `impl<T> tr for T` gives `t` the trait.
pub fn blanket_applies(t: Type, tr: &str) -> bool {
    !matches!(t, Type::Unknown) && has_rule(BLANKET_KEY, &[GArg::Type(t)], tr)
}

thread_local! {
    /// The types whose `Send` (`true`) or `Sync` is being found out.
    static AUTO_OPEN: RefCell<Vec<(Type, bool)>> = const { RefCell::new(Vec::new()) };
}

thread_local! {
    /// The traits whose methods say with a lifetime that a value of a type parameter may
    /// borrow: `own Result<Self, i32> fn read(string<'a> text);`.
    static LENDING: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// `V::Value` → `V`, the trait and the name.
    static PROJECTED_FROM: RefCell<HashMap<usize, (usize, String, String)>> = RefCell::new(HashMap::default());
    /// The types of a trait whose values borrow the value they were made from: `Iter` of
    /// `own Iter<'a> fn iter(&'a this);`.
    static LENT_PARTS: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
}

pub fn set_projected_from(p: usize, base: usize, tr: &str, name: &str) {
    PROJECTED_FROM.with(|t| t.borrow_mut().insert(p, (base, tr.to_string(), name.to_string())));
}

pub fn set_lent_parts(parts: Vec<(String, String)>) {
    LENT_PARTS.with(|t| *t.borrow_mut() = parts)
}

pub fn set_lending_traits(names: Vec<String>) {
    LENDING.with(|t| *t.borrow_mut() = names)
}

/// Whether values that the trait gives may hold borrows.
pub fn is_lending(tr: &str) -> bool {
    LENDING.with(|t| t.borrow().iter().any(|x| x == tr))
}

/// Whether a value of the type parameter may hold a borrow that a trait gave it
/// (like Rust's `T : Read<'a>`); not with `T : 'static`.
pub fn param_lends(p: usize) -> bool {
    if let Some((base, tr, name)) = PROJECTED_FROM.with(|t| t.borrow().get(&p).cloned()) {
        let lent = || LENT_PARTS.with(|t| t.borrow().iter().any(|(t, n)| *t == tr && *n == name));
        return !param_bounds(p).iter().any(|b| b == STATIC) && (lent() || param_lends(base));
    }
    LENDING.with(|t| {
        let t = t.borrow();
        !t.is_empty() && {
            let bounds = param_bounds(p);
            bounds.iter().any(|b| t.contains(b)) && !bounds.iter().any(|b| b == STATIC)
        }
    })
}

/// `where F : 'static`, kept among the traits a type parameter needs.
pub const STATIC: &str = "'static";
/// A value of the type may be given to another thread.
pub const SEND: &str = "std::core::Send";
/// Several threads may use a value of the type through read-only borrows.
pub const SYNC: &str = "std::core::Sync";

/// `Send` and `Sync` are not written: a type has them when all its parts do (like in
/// Rust), unless an `unsafe impl` says it. Gives `t`, the part of it
/// that lacks what it needs, the part of that one... down to the reason
/// (each with whether it is `Send` it lacks).
pub fn lacks_auto(t: Type, tr: &str, seen: &mut Vec<(Type, bool)>) -> Option<Vec<(Type, bool)>> {
    let send = tr == SEND;
    let within = |mut inner: Vec<(Type, bool)>| {
        inner.insert(0, (t, send));
        inner
    };
    if seen.contains(&(t, send)) {
        return None;
    }
    // Behind a borrow: `&T` can be sent when `T` can be shared, `&mut T` like a `T`.
    let mut behind = |x: Type, mutable: bool| {
        let need = if send && mutable { SEND } else { SYNC };
        match x {
            Type::Slice(id) => lacks_auto(slice_elem(id), need, seen),
            x => lacks_auto(x, need, seen),
        }
        .map(within)
    };
    let parts = match t {
        Type::Ptr(_) => return Some(vec![(t, send)]),
        Type::Param(p) => return (!param_bounds(p).iter().any(|b| b == tr)).then(|| vec![(t, send)]),
        Type::Slice(_) => return behind(t, false),
        Type::Borrow(id) => return behind(borrow_info(id).0, borrow_info(id).1),
        Type::Ref(id) => return behind(ref_info(id).0, ref_info(id).1),
        Type::Closure(id) => {
            return closure(id).captures.iter().find_map(|c| {
                let read = match c.mode {
                    Capture::Value => c.ty.reference == RefKind::Shared,
                    m => m != Capture::Mut && c.ty.reference != RefKind::Mut,
                };
                lacks_auto(c.ty.base, if read { SYNC } else { tr }, seen).map(within)
            });
        }
        Type::Array(id) => vec![array_info(id).0],
        Type::Tuple(id) => tuple_elems(id),
        Type::Result(id) => <[Type; 2]>::from(result_types(id)).to_vec(),
        Type::Struct(_) | Type::Enum(_) => {
            let rules = type_key(t).and_then(|k| impl_rules(tr, k));
            if let Some(rule) = rules.as_ref().and_then(|r| r.first()) {
                if has_impl(t, tr) {
                    return None;
                }
                // Which of its arguments lacks what the `impl` asks for.
                let args = key_and_args(t).map(|k| k.1).unwrap_or_default();
                let lacking = rule.iter().zip(args).find_map(|(need, a)| match a {
                    GArg::Type(a) => need.iter().filter(|b| *b == SEND || *b == SYNC).find_map(|b| lacks_auto(a, b, seen)),
                    GArg::Len(_) => None,
                });
                return Some(within(lacking.unwrap_or_default()));
            }
            // Threads could change it at the same time.
            if !send && has_impl(t, "std::core::InnerMut") {
                return Some(vec![(t, send)]);
            }
            match t {
                Type::Struct(id) => struct_fields(id),
                Type::Enum(id) => enum_payloads(id),
                _ => Vec::new(),
            }
        }
        _ => return None,
    };
    seen.push((t, send));
    parts.into_iter().find_map(|x| lacks_auto(x, tr, seen)).map(within)
}

/// Whether there is an `impl` of `tr` for the type, whatever it asks of the arguments.
pub fn has_rule_for(t: Type, tr: &str) -> bool {
    type_key(t).is_some_and(|k| impl_rules(tr, k).is_some())
}

/// What each `impl` of `tr` for this key asks of the arguments, if there is one.
fn impl_rules(tr: &str, key: usize) -> Option<Rc<Vec<Vec<Vec<String>>>>> {
    IMPL_RULES.with(|r| r.borrow().get(tr)?.get(&key).cloned())
}

/// Whether an `impl` of `tr` for the type with this key (template) fits the arguments.
fn has_rule(key: usize, args: &[GArg], tr: &str) -> bool {
    let Some(rules) = impl_rules(tr, key) else { return false };
    rules.iter().any(|bounds| {
        bounds.iter().zip(args.iter()).all(|(need, arg)| match arg {
            GArg::Type(a) => need.iter().all(|b| implements(*a, b)),
            GArg::Len(_) => true,
        })
    })
}

/// Array lengths at or above this number stand for a constant parameter
/// (`T[N]`): the length is not known until the generic code is used.
pub const PARAM_LEN: usize = 1 << 40;

/// An argument of a generic struct: a type, or a length (for `i32 N`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GArg {
    Type(Type),
    Len(usize),
}

impl fmt::Display for GArg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GArg::Type(t) => write!(f, "{t}"),
            GArg::Len(n) => match len_param(*n) {
                Some(c) => f.write_str(&const_param(c).0),
                None => write!(f, "{n}"),
            },
        }
    }
}

pub fn register_param(name: &str) -> usize {
    PARAMS.with(|t| {
        let mut t = t.borrow_mut();
        t.push((name.to_string(), Vec::new()));
        t.len() - 1
    })
}

pub fn set_param_bounds(id: usize, mut bounds: Vec<String>) {
    // An enum without data is always copied, compared with `==` and printed.
    if bounds.iter().any(|b| b == "std::core::Enum") {
        for implied in ["std::core::Copy", "std::core::Equatable", "std::core::Printable"] {
            if !bounds.iter().any(|b| b == implied) {
                bounds.push(implied.to_string());
            }
        }
    }
    PARAMS.with(|t| t.borrow_mut()[id].1 = bounds)
}

pub fn param_name(id: usize) -> String {
    PARAMS.with(|t| t.borrow()[id].0.clone())
}

pub fn param_bounds(id: usize) -> Vec<String> {
    PARAMS.with(|t| t.borrow()[id].1.clone())
}

pub fn register_const_param(name: &str, ty: Type) -> usize {
    CONSTS.with(|t| {
        let mut t = t.borrow_mut();
        t.push((name.to_string(), ty));
        t.len() - 1
    })
}

/// Name and number type of a constant parameter.
pub fn const_param(id: usize) -> (String, Type) {
    CONSTS.with(|t| t.borrow()[id].clone())
}

/// The constant parameter an array length stands for, if any.
pub fn len_param(len: usize) -> Option<usize> {
    (len >= PARAM_LEN).then(|| len - PARAM_LEN)
}

pub fn set_instance(sid: usize, template: usize, args: Vec<GArg>) {
    INSTANCES.with(|t| {
        t.borrow_mut().insert(sid, (template, args));
    })
}

/// The generic struct a struct was made from, and its arguments.
pub fn instance_of(sid: usize) -> Option<(usize, Vec<GArg>)> {
    INSTANCES.with(|t| t.borrow().get(&sid).cloned())
}

pub fn add_impl_rule(trait_name: &str, template: usize, arg_bounds: Vec<Vec<String>>) {
    IMPL_RULES.with(|t| Rc::make_mut(t.borrow_mut().entry(trait_name.to_string()).or_default().entry(template).or_default()).push(arg_bounds))
}

/// Whether values of this type can be printed and turned into text.
pub fn printable(t: Type) -> bool {
    match t {
        Type::Tuple(id) => tuple_elems(id).into_iter().all(printable),
        Type::Enum(id) => has_impl(t, "std::core::Printable") || once_open(t, "std::core::Printable", || enum_payloads(id).into_iter().all(printable)),
        Type::Array(_) | Type::Slice(_) => printable(t.elem().unwrap()),
        Type::Struct(_) | Type::Param(_) => implements(t, "std::core::Printable"),
        Type::Func(_) | Type::Closure(_) | Type::Result(_) | Type::Void | Type::Ptr(_) | Type::Writer => false,
        Type::Borrow(id) => printable(borrow_info(id).0),
        // `&T` prints the value it borrows (like Rust).
        Type::Ref(id) => printable(ref_info(id).0),
        _ => true,
    }
}

thread_local! {
    /// The questions `once_open` is answering.
    static OPEN: std::cell::RefCell<Vec<(Type, &'static str)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Whether the parts of an enum have the trait. An enum inside itself
/// (`enum Tree { Leaf(i32), Node(Box<Tree>) }`) decides nothing new.
fn once_open(t: Type, tr: &'static str, parts: impl FnOnce() -> bool) -> bool {
    if OPEN.with(|o| o.borrow().contains(&(t, tr))) {
        return true;
    }
    OPEN.with(|o| o.borrow_mut().push((t, tr)));
    let has = parts();
    OPEN.with(|o| o.borrow_mut().pop());
    has
}

thread_local! {
    /// The types `not_cloneable` is looking at: a type that contains itself
    /// (through `List<Node>`) can be copied when everything else in it can.
    static CLONING: std::cell::RefCell<Vec<Type>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The part of a type because of which `x.copy()` does not work on it (it may be
/// the type itself), or `None` when it does: the trait `Clone`. A type has it from
/// `impl Clone`, or when it has no `Drop` and all its parts have it.
pub fn not_cloneable(t: Type) -> Option<Type> {
    const CLONE: &str = "std::core::Clone";
    let own = matches!(t, Type::Struct(_) | Type::Enum(_));
    if own && CLONING.with(|c| c.borrow().contains(&t)) {
        return None;
    }
    CLONING.with(|c| c.borrow_mut().push(t));
    let first = |parts: Vec<Type>| parts.into_iter().find_map(not_cloneable);
    let r = match t {
        Type::Param(id) => (!param_bounds(id).iter().any(|b| b == CLONE || b == "std::core::Copy")).then_some(t),
        Type::Struct(_) | Type::Enum(_) if has_impl(t, CLONE) => None,
        Type::Struct(_) if has_impl(t, "std::core::Drop") || has_impl(t, "std::core::InnerMut") => Some(t),
        // Which field of a union holds a value is not known (a `copy union` is copied whole).
        Type::Struct(id) if is_union(id) => (!t.is_copy()).then_some(t),
        Type::Struct(id) => first(struct_fields(id)),
        Type::Enum(id) => first(enum_payloads(id)),
        Type::Tuple(id) => first(tuple_elems(id)),
        Type::Array(id) => not_cloneable(array_info(id).0),
        Type::Result(id) => first(vec![result_types(id).0, result_types(id).1]),
        Type::Borrow(id) => borrow_info(id).1.then_some(t),
        Type::Ref(id) => ref_info(id).1.then_some(t),
        Type::Slice(_) | Type::Writer => Some(t),
        Type::Closure(_) => (!t.is_copy()).then_some(t),
        _ => None,
    };
    CLONING.with(|c| c.borrow_mut().pop());
    r
}

/// Whether a value of this type (or a part of it) is cleaned up (`Drop`) or can
/// change behind a read borrow (`InnerMut`); a type parameter may be such a type.
pub fn needs_own_place(t: Type) -> bool {
    fn walk(t: Type, seen: &mut Vec<Type>) -> bool {
        if seen.contains(&t) {
            return false;
        }
        seen.push(t);
        match t {
            Type::Struct(_) | Type::Enum(_) if has_impl(t, "std::core::Drop") || has_impl(t, "std::core::InnerMut") => true,
            Type::Param(_) => true,
            Type::Struct(id) => struct_fields(id).into_iter().any(|f| walk(f, seen)),
            Type::Enum(id) => enum_payloads(id).into_iter().any(|f| walk(f, seen)),
            Type::Tuple(id) => tuple_elems(id).into_iter().any(|f| walk(f, seen)),
            Type::Array(id) => len_param(array_info(id).1).is_some() || walk(array_info(id).0, seen),
            Type::Result(id) => walk(result_types(id).0, seen) || walk(result_types(id).1, seen),
            Type::Closure(id) => closure(id).captures.iter().any(|c| c.mode == Capture::Value && !c.ty.is_ref() && walk(c.ty.base, seen)),
            _ => false,
        }
    }
    walk(t, &mut Vec::new())
}

/// The type as it would be written in a program; `None` for types that a
/// constant value cannot have or that depend on a type parameter.
pub fn type_expr(t: Type, span: &crate::ast::Span) -> Option<crate::ast::Spanned<crate::ast::TypeExpr>> {
    written(t, span, false)
}

/// A length as the argument of a number parameter: `16`, or `N` in generic code.
pub fn len_expr(n: usize) -> crate::ast::TypeExpr {
    let name = len_param(n).map_or(n.to_string(), |c| const_param(c).0);
    crate::ast::TypeExpr::Named { name, mark: crate::ast::Mode::Read, legacy: None }
}

/// The type as it would be written in generic code: also type parameters (`T`, `A::Error`)
/// and types that borrow. `None` for types without a name (closures).
pub fn type_expr_in_generics(t: Type, span: &crate::ast::Span) -> Option<crate::ast::Spanned<crate::ast::TypeExpr>> {
    written(t, span, true)
}

fn written(t: Type, span: &crate::ast::Span, all: bool) -> Option<crate::ast::Spanned<crate::ast::TypeExpr>> {
    use crate::ast::{Mode, TypeExpr};
    let mark = Mode::Read;
    let named = |name: String| TypeExpr::Named { name, mark, legacy: None };
    let len = |n: usize| match len_param(n) {
        Some(c) => all.then(|| const_param(c).0),
        None => Some(n.to_string()),
    };
    let args = |args: Vec<GArg>| -> Option<Vec<crate::ast::Spanned<TypeExpr>>> {
        args.into_iter()
            .map(|a| match a {
                GArg::Type(t) => written(t, span, all),
                GArg::Len(n) if all => Some((named(len(n)?), span.clone())),
                GArg::Len(_) => None,
            })
            .collect()
    };
    let te = match t {
        Type::Str | Type::Bool | Type::Char | Type::F32 | Type::F64 => named(t.to_string()),
        t if t.is_int() => named(t.to_string()),
        Type::Struct(id) => match instance_of(id) {
            Some((_, a)) => TypeExpr::Generic { name: struct_name(id).split('<').next()?.to_string(), args: args(a)?, mark },
            None => named(struct_name(id)),
        },
        Type::Enum(id) => match enum_instance_of(id) {
            Some((_, a)) => TypeExpr::Generic { name: enum_name(id).split('<').next()?.to_string(), args: args(a)?, mark },
            None => named(enum_name(id)),
        },
        Type::Tuple(id) => TypeExpr::Tuple { elems: tuple_elems(id).into_iter().map(|e| written(e, span, all)).collect::<Option<_>>()?, mark },
        Type::Array(id) => {
            let (e, n) = array_info(id);
            TypeExpr::Array { elem: Box::new(written(e, span, all)?), len: Some((len(n)?, span.clone())), calc: None, mark }
        }
        _ if !all => return None,
        Type::Void | Type::Writer => named(t.to_string()),
        Type::Param(p) => named(param_name(p)),
        Type::Result(id) => {
            let (ok, err) = result_types(id);
            TypeExpr::Generic { name: "Result".to_string(), args: vec![written(ok, span, all)?, written(err, span, all)?], mark }
        }
        Type::Slice(id) => TypeExpr::Array { elem: Box::new(written(slice_elem(id), span, all)?), len: None, calc: None, mark },
        Type::Ptr(id) | Type::Ref(id) => {
            let amp = matches!(t, Type::Ref(_));
            let (e, writable) = if amp { ref_info(id) } else { ptr_info(id) };
            TypeExpr::Ptr { elem: Box::new(written(e, span, all)?), writable, amp, mark, old: None }
        }
        _ => return None,
    };
    Some((te, span.clone()))
}

/// Whether `==` / `!=` work on this type (arrays and slices element by element).
pub fn equatable(t: Type) -> bool {
    match t {
        Type::Slice(id) => equatable(slice_elem(id)),
        Type::Ptr(_) => true,
        Type::Array(id) => equatable(array_info(id).0),
        Type::Enum(id) => has_impl(t, "std::core::Equatable") || once_open(t, "std::core::Equatable", || enum_payloads(id).into_iter().all(equatable)),
        Type::Tuple(id) => tuple_elems(id).into_iter().all(equatable),
        Type::Struct(_) | Type::Param(_) => implements(t, "std::core::Equatable"),
        Type::Borrow(id) => equatable(borrow_info(id).0),
        Type::Func(_) | Type::Closure(_) | Type::Result(_) | Type::Void | Type::Writer | Type::Ref(_) => false,
        _ => true,
    }
}

/// Whether a type has a trait: a type parameter when its `where` asks for it,
/// a struct through `impl Trait for ...`, built-in types have the built-in
/// traits `Copy`, `Equatable`, `Comparable` (numbers, `string`) and `Printable`.
/// The operator traits that numbers and `bool` have: given by the compiler,
/// not written in std/core.fl (a known exception, see SPEC §16.7). Integers
/// have `Add<i32> for i32`... and `Shl` / `Shr` of any integer, floats the
/// arithmetic ones, `bool` the bit ones; each also with its `...Assign`.
pub fn builtin_op_trait(t: Type, tr: &str) -> bool {
    let Some(name) = tr.strip_prefix("std::core::") else { return false };
    let name = name.strip_suffix("Assign").unwrap_or(name);
    match name {
        "Add" | "Sub" | "Mul" | "Div" | "Rem" => t.is_numeric(),
        "Neg" => t.is_signed_int() || t.is_float(),
        "BitAnd" | "BitOr" | "BitXor" => t.is_int() || t == Type::Bool,
        "Not" => t.is_int() || t == Type::Bool,
        "Shl" | "Shr" => t.is_int(),
        _ => false,
    }
}

/// The trait arguments of the operator traits of a number or `bool`
/// (`[[i32]]` for `Add` of `i32`; every integer for `Shl`).
pub fn builtin_op_trait_args(t: Type, tr: &str) -> Vec<Vec<Type>> {
    if !builtin_op_trait(t, tr) || tr.ends_with("Neg") || tr.ends_with("Not") {
        return Vec::new();
    }
    if tr.contains("Shl") || tr.contains("Shr") {
        return [Type::I8, Type::I16, Type::I32, Type::I64, Type::I128, Type::Isize, Type::U8, Type::U16, Type::U32, Type::U64, Type::U128, Type::Usize]
            .into_iter()
            .map(|a| vec![a])
            .collect();
    }
    vec![vec![t]]
}

/// The name under which the interpreter keeps the type of the parameter `T` for
/// `mem::sizeOf<T>()` (see `Checker::size_name`).
pub fn size_param(name: &str) -> String {
    format!("{name}{SIZE_MARK}")
}

/// At the end of the names `size_param` makes. No program can write it.
pub const SIZE_MARK: char = '\u{2BB}';

/// Ends the name of the declaration with parameters of a trait whose
/// parameters all have a default (see trait_defaults.rs).
pub const TRAIT_MARK: char = '\u{2B9}';

/// `std::core::Equatable` of its declaration with the parameters.
pub fn plain_trait(tr: &str) -> Option<&str> {
    tr.strip_suffix(TRAIT_MARK)
}

pub fn implements(t: Type, tr: &str) -> bool {
    // `T : Equatable` is `T : Equatable<T>` too.
    if plain_trait(tr).is_some_and(|plain| implements(t, plain)) {
        return true;
    }
    if tr == STATIC {
        return !crate::checker::holds_in(t, &mut Vec::new(), &|t| matches!(t, Type::Param(p) if !param_bounds(p).iter().any(|b| b == STATIC)));
    }
    if tr == SEND || tr == SYNC {
        // A type inside itself (`struct Node { Option<Box<Node>> next; }`) decides nothing new.
        let at = (t, tr == SEND);
        if AUTO_OPEN.with(|o| o.borrow().contains(&at)) {
            return true;
        }
        AUTO_OPEN.with(|o| o.borrow_mut().push(at));
        let has = lacks_auto(t, tr, &mut Vec::new()).is_none();
        AUTO_OPEN.with(|o| o.borrow_mut().pop());
        return has;
    }
    if !matches!(t, Type::Unknown) && has_rule(BLANKET_KEY, &[GArg::Type(t)], tr) {
        return true;
    }
    match t {
        Type::Unknown => true,
        // What is copied by itself has `copy()` too.
        Type::Param(id) => param_bounds(id).iter().any(|b| b == tr || (tr == "std::core::Clone" && b == "std::core::Copy")),
        _ if tr == "std::core::Copy" => t.is_copy(),
        _ if tr == "std::core::Clone" => not_cloneable(t).is_none(),
        Type::Struct(_) => has_impl(t, tr),
        Type::Enum(_) if has_impl(t, tr) => true,
        // `Fn` brings `FnMut`, which brings `FnOnce`.
        _ if fn_trait(tr).is_some() => callable(t).is_some_and(|(kind, _)| Some(kind) <= fn_trait(tr)),
        Type::Enum(id) if tr == "std::core::Enum" => enum_payloads(id).is_empty(),
        _ if builtin_op_trait(t, tr) => true,
        _ if (type_key(t).is_some() || matches!(t, Type::Tuple(_) | Type::Result(_))) && has_impl(t, tr) => true,
        _ => match tr {
            "std::core::Printable" => printable(t),
            "std::core::Equatable" => equatable(t),
            "std::core::Comparable" => t.is_numeric() || t == Type::Str || t == Type::Char,
            _ => false,
        },
    }
}

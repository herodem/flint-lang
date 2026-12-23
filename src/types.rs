//! Built-in types of Flint.

use std::cell::RefCell;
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
            Type::Struct(_) => "struct",
            Type::Enum(_) => "enum",
            Type::Tuple(_) => "tuple",
            Type::Result(_) => "Result",
            Type::Array(_) => "array",
            Type::Slice(_) => "slice",
            Type::Ptr(_) => "pointer",
            Type::Borrow(_) => "borrow",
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
            // A type parameter is copied only when it must be `Copy`.
            Type::Param(id) => param_bounds(id).iter().any(|b| b == "std::core::Copy"),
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
                if matches!(t, Type::Ptr(_)) {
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

    /// Whether two types are the same, except that a writable pointer may be
    /// used where a read-only one is expected.
    pub fn fits_into(self, expected: Type) -> bool {
        if self == expected {
            return true;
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
            Type::I64 | Type::U64 | Type::F64 | Type::Isize | Type::Usize | Type::Ptr(_) | Type::Borrow(_) => 8,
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
    static PACKED: RefCell<std::collections::HashSet<usize>> = RefCell::new(std::collections::HashSet::new());
}

pub fn set_packed(id: usize) {
    PACKED.with(|t| t.borrow_mut().insert(id));
}

pub fn is_packed(id: usize) -> bool {
    PACKED.with(|t| t.borrow().contains(&id))
}

/// Whether a value of type `t` needs an address divisible by more than 1, so
/// inside a packed struct it may lie at a wrong one. A type parameter may be
/// any type, so it does.
pub fn needs_alignment(t: Type) -> bool {
    match t {
        Type::I8 | Type::U8 | Type::Bool | Type::Void | Type::Unknown => false,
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
    static STRUCT_FIELDS: RefCell<std::collections::HashMap<usize, Vec<Type>>> = RefCell::new(std::collections::HashMap::new());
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
    static INSTANCES: RefCell<std::collections::HashMap<usize, (usize, Vec<GArg>)>> = RefCell::new(std::collections::HashMap::new());
    /// `impl Trait for Struct` declarations: the trait, the struct (template) and,
    /// for every argument of a generic struct, the traits it must have for the
    /// impl to apply (`impl<T> Printable for Box<T> where T : Printable`).
    static IMPL_RULES: RefCell<Vec<(String, usize, Vec<Vec<String>>)>> = const { RefCell::new(Vec::new()) };
    /// For every enum made from a generic enum (`Option<i32>`): the enum it was
    /// made from (its template) and the arguments.
    static ENUM_INSTANCES: RefCell<std::collections::HashMap<usize, (usize, Vec<GArg>)>> = RefCell::new(std::collections::HashMap::new());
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

/// The built-in types an `impl Trait for ...` may name.
pub const IMPL_BUILTINS: [Type; 18] = [
    Type::I8, Type::I16, Type::I32, Type::I64, Type::I128, Type::Isize,
    Type::U8, Type::U16, Type::U32, Type::U64, Type::U128, Type::Usize,
    Type::F32, Type::F64, Type::Bool, Type::Char, Type::Str, Type::Writer,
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
/// slices (`impl<T> X for T[]`); other types have one.
pub fn keys_and_args(t: Type) -> Vec<(usize, Vec<GArg>)> {
    let mut v: Vec<_> = key_and_args(t).into_iter().collect();
    if let Type::Slice(id) = t {
        v.push((SLICES_KEY, vec![GArg::Type(slice_elem(id))]));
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

/// Whether the type parameter `p` occurs in `t` (`Q`, `List<Q>`, `Q[]`).
pub fn mentions_param(t: Type, p: usize) -> bool {
    match t {
        Type::Param(q) => q == p,
        Type::Slice(id) => mentions_param(slice_elem(id), p),
        Type::Array(id) => mentions_param(array_info(id).0, p),
        Type::Tuple(id) => tuple_elems(id).into_iter().any(|e| mentions_param(e, p)),
        Type::Borrow(id) => mentions_param(borrow_info(id).0, p),
        Type::Struct(_) | Type::Enum(_) => key_and_args(t).is_some_and(|(_, args)| args.iter().any(|a| matches!(a, GArg::Type(x) if mentions_param(*x, p)))),
        _ => false,
    }
}

/// Whether a blanket `impl<T> tr for T` gives `t` the trait.
pub fn blanket_applies(t: Type, tr: &str) -> bool {
    !matches!(t, Type::Unknown) && has_rule(BLANKET_KEY, &[GArg::Type(t)], tr)
}

/// Whether an `impl` of `tr` for the type with this key (template) fits the arguments.
fn has_rule(key: usize, args: &[GArg], tr: &str) -> bool {
    let rules: Vec<Vec<Vec<String>>> = IMPL_RULES.with(|r| {
        r.borrow()
            .iter()
            .filter(|(n, s, _)| n == tr && *s == key)
            .map(|(_, _, b)| b.clone())
            .collect()
    });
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
    IMPL_RULES.with(|t| t.borrow_mut().push((trait_name.to_string(), template, arg_bounds)))
}

/// Whether values of this type can be printed and turned into text.
pub fn printable(t: Type) -> bool {
    match t {
        Type::Tuple(id) => tuple_elems(id).into_iter().all(printable),
        Type::Enum(id) => has_impl(t, "std::core::Printable") || enum_payloads(id).into_iter().all(printable),
        Type::Array(_) | Type::Slice(_) => printable(t.elem().unwrap()),
        Type::Struct(_) | Type::Param(_) => implements(t, "std::core::Printable"),
        Type::Func(_) | Type::Result(_) | Type::Void | Type::Ptr(_) | Type::Writer => false,
        Type::Borrow(id) => printable(borrow_info(id).0),
        _ => true,
    }
}

/// Whether `==` / `!=` work on this type (arrays element by element; not slices).
pub fn equatable(t: Type) -> bool {
    match t {
        Type::Slice(_) => false,
        Type::Ptr(_) => true,
        Type::Array(id) => equatable(array_info(id).0),
        Type::Enum(id) => has_impl(t, "std::core::Equatable") || enum_payloads(id).into_iter().all(equatable),
        Type::Tuple(id) => tuple_elems(id).into_iter().all(equatable),
        Type::Struct(_) | Type::Param(_) => implements(t, "std::core::Equatable"),
        Type::Borrow(id) => equatable(borrow_info(id).0),
        Type::Func(_) | Type::Result(_) | Type::Void | Type::Writer => false,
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

pub fn implements(t: Type, tr: &str) -> bool {
    if !matches!(t, Type::Unknown) && has_rule(BLANKET_KEY, &[GArg::Type(t)], tr) {
        return true;
    }
    match t {
        Type::Unknown => true,
        Type::Param(id) => param_bounds(id).iter().any(|b| b == tr),
        _ if tr == "std::core::Copy" => t.is_copy(),
        Type::Struct(_) => has_impl(t, tr),
        Type::Enum(_) if has_impl(t, tr) => true,
        Type::Enum(id) if tr == "std::core::Enum" => enum_payloads(id).is_empty(),
        _ if builtin_op_trait(t, tr) => true,
        _ if type_key(t).is_some() && has_impl(t, tr) => true,
        _ => match tr {
            "std::core::Printable" => printable(t),
            "std::core::Equatable" => equatable(t),
            "std::core::Comparable" => t.is_numeric() || t == Type::Str || t == Type::Char,
            _ => false,
        },
    }
}

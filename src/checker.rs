//! Semantic checks: names, types, mutability, ownership (moves with `own`),
//! borrowing (read borrows by default, `mut` borrows, valid until their last
//! use) and structs.
//!
//! Structs and other values that are not copied are borrowed without a type of
//! their own (`&i32` / `&mut i32` are in ref_check.rs). A variable or parameter is a borrow
//! because of how it was bound: `T x` / `v := list` (read borrow), `mut T x` /
//! `v := mut list` (mutable borrow). Inside the checker a borrow is a [`Ty`]
//! whose `reference` is `Shared` or `Mut`.

use crate::tables::{HashMap, HashSet, Mark, Noted};

use crate::ast::*;
use crate::error::Diag;
use crate::modules::unused_use::{self, Picked};

#[path = "generics.rs"]
mod generics;
#[path = "sync_check.rs"]
mod sync_check;
#[path = "op_traits.rs"]
pub mod op_traits;
pub use op_traits::OpUse;

#[path = "index_check.rs"]
mod index_check;
#[path = "deref_check.rs"]
mod deref_check;
#[path = "complete_check.rs"]
mod complete_check;
pub use complete_check::look;
#[path = "ref_check.rs"]
mod ref_check;
#[path = "closures.rs"]
mod closures;
#[path = "drop_check.rs"]
mod drop_check;
#[path = "two_phase.rs"]
mod two_phase;
#[path = "borrow_parts.rs"]
mod borrow_parts;
use borrow_parts::{part_text, parts_meet};
#[path = "contracts.rs"]
mod contracts;
#[path = "const_lens.rs"]
pub mod const_lens;
use const_lens::Length;
#[path = "lifetimes.rs"]
mod lifetimes;
pub use contracts::{Conditions, ContractInfo, REQ_FN};
pub use generics::{ConstArg, EmptyShape};
use generics::{GScope, GenericEnum, GenericFn, GenericStruct, ImplInfo, TraitInfo, GP};
use crate::types::{
    array_info, enum_payloads, fn_sig, intern_array, intern_ptr, intern_fn, intern_fn_abi, intern_result, intern_slice, intern_tuple, parse_float_literal, parse_int_literal,
    register_enum, register_struct, result_types, set_enum_payloads, tuple_elems, type_key, RefKind, Ty, Type,
};

/// Types of number literals, keyed by the literal's span. Used by the interpreter.
pub type LitTypes = HashMap<(usize, usize), Type>;

/// Where a closure (by its span) takes the n-th thing it keeps from: a variable and the
/// steps from it.
type CaptureFrom = HashMap<((usize, usize), usize), (String, Vec<String>)>;

/// What running a closure needs to know.
#[derive(Debug, Clone)]
pub struct ClosureInfo {
    /// The variables it uses, in the order it keeps them.
    pub captures: Vec<KeptPart>,
    /// It gives away something it keeps, so it is called only once (`FnOnce`).
    pub once: bool,
    /// It is copied like a number.
    pub copy: bool,
}

/// A variable, or a part of one, that a closure keeps.
#[derive(Debug, Clone)]
pub struct KeptPart {
    /// Its name in the body of the lambda (`p`, or `p.pos` for a part; see `capture_parts`).
    pub name: String,
    /// The place it is taken from where the lambda is written: a variable and the steps from it.
    pub from: Spanned<Expr>,
    pub kept: Kept,
}

/// How a closure keeps a variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// A borrow of the variable.
    Borrow,
    /// The borrow the variable holds itself (for changing with `true`), given on by `move`.
    Lent(bool),
    Copy,
    /// The variable gave its value to the closure.
    Moved,
}

/// The place `recv.field` of a call `recv.field(...)`.
pub fn field_of(recv: &Spanned<Expr>, field: &Spanned<String>) -> Spanned<Expr> {
    (Expr::Field { base: Box::new(recv.clone()), field: field.clone() }, recv.1.start..field.1.end)
}

impl ClosureInfo {
    /// `at`: where the lambda is; `from`: where the parts it keeps come from.
    fn new(t: Type, at: (usize, usize), from: &CaptureFrom) -> Self {
        let Type::Closure(id) = t else { unreachable!("a closure") };
        let c = crate::types::closure(id);
        let kept = |c: &crate::types::Captured| {
            if c.mode != crate::types::Capture::Value {
                Kept::Borrow
            } else if c.ty.is_ref() {
                Kept::Lent(c.ty.reference == RefKind::Mut)
            } else if c.ty.is_copy() || c.ty.base.amp().is_some() {
                Kept::Copy
            } else {
                Kept::Moved
            }
        };
        let part = |(i, c): (usize, &crate::types::Captured)| {
            let (root, steps) = from.get(&(at, i)).cloned().unwrap_or((c.name.clone(), Vec::new()));
            let name = c.key.clone();
            let from = steps.into_iter().fold((Expr::Var(root), 0..0), |base, s| {
                let e = if s == "*" { Expr::Deref(Box::new(base)) } else { Expr::Field { base: Box::new(base), field: (s, 0..0) } };
                (e, 0..0)
            });
            KeptPart { name, from, kept: kept(c) }
        };
        ClosureInfo { captures: c.captures.iter().enumerate().map(part).collect(), once: c.kind == 2, copy: t.is_copy() }
    }
}

/// What the interpreter needs to know from the checker.
pub struct Info {
    pub lits: LitTypes,
    /// Calls of functions with `const` parameters or a pack, for the `const { }`
    /// blocks that run when compiling (see `interp::const_checks`).
    pub const_calls: Vec<ConstCall>,
    /// Constants of types whose value cannot be computed and which nothing uses
    /// (see `interp::compute_consts`). They are not in `global_order`.
    pub no_values: HashMap<String, Diag>,
    /// The values of the globals that are a number, a `bool` or a `char`, computed when
    /// compiling (see `interp::compute_consts`).
    pub values: HashMap<String, crate::interp::Scalar>,
    /// Automatic dereference (`b.name` on a `Box<Player>`): by the span of the
    /// field or method name, the `deref` calls to make on the value before it,
    /// in order (`true` = `derefMut`).
    pub derefs: HashMap<(usize, usize), Vec<bool>>,
    /// Places of types with operator traits (`Get`, `Set`, `AddAssign`...):
    /// what each use becomes, by span (see `op_traits`).
    pub op_uses: HashMap<(usize, usize), OpUse>,
    /// `const`s of functions that a `&K` keeps for the whole program.
    pub kept_consts: op_traits::KeptConsts,
    /// Deref coercion, like Rust: a value lent where a borrow of the type its
    /// `deref` gives is expected (`greet(name)` with a `String` for `string`).
    /// By the span of the value: how many `*` to put in front, and whether it
    /// is lent for changing (`mut *b`).
    pub coercions: HashMap<(usize, usize), (usize, bool)>,
    /// `cfg["port"]` with `impl Index<K>`: by the span of the key expression,
    /// the method to call (`index[string]` or `indexMut[string]`).
    pub index_calls: HashMap<(usize, usize), String>,
    /// `g["a"]` through wrappers: the `deref` calls before the indexer (`true` = `derefMut`).
    pub index_derefs: HashMap<(usize, usize), Vec<bool>>,
    /// Spans of place expressions (`list`, `p.name`) that produce a read borrow
    /// instead of a copy of the value.
    pub borrows: HashSet<(usize, usize)>,
    /// `&s`, `&a[0..2]` that give a `&T[]`: the slice itself, not its address.
    pub slice_refs: HashSet<(usize, usize)>,
    /// `MAX` of `&mut MAX`: a copy of the `const` is lent.
    pub const_copies: HashSet<(usize, usize)>,
    /// What is allowed but probably not meant.
    pub warnings: Vec<Diag>,
    /// Whose methods the calls mean, for `unused_use::report`.
    pub picked: Picked,
    /// Where a borrow kept in an `Option` is taken out (`Some(v) =>` names,
    /// `x.unwrap()` calls): the value there is the borrow itself.
    pub kept_borrows: HashSet<(usize, usize)>,
    /// Every `match` with a value whose arms lend something: it gives a borrow.
    pub lent_matches: HashSet<(usize, usize)>,
    /// The type of every `match` with a value.
    pub match_types: HashMap<(usize, usize), TypeExpr>,
    /// Fields that keep a borrow (`&'a Player p;`, `&'a mut HashMap<K, V> map;`):
    /// struct name (without type arguments) and field name.
    pub borrow_fields: HashSet<(String, String)>,
    /// Spans of field and variant data types that keep a borrow (`&'a Player`).
    pub borrow_types: HashSet<(usize, usize)>,
    /// Spans of variables in `x = value;` where `x` is a `mut` parameter: the
    /// value goes to the caller's variable instead of replacing `x` itself.
    pub write_through: HashSet<(usize, usize)>,
    /// Spans of calls of built-in methods (`toString`, `i32::parse`, `or`, `isOk`, `isErr`).
    pub builtins: HashSet<(usize, usize)>,
    /// Every enum by name, as the interpreter needs it.
    pub enums: HashMap<String, EnumRt>,
    /// Indexes (into `Program::globals`) of the globals that get their value
    /// before `main` starts, in the order they are computed: first the
    /// compile-time values (constants and `mut` globals, each after the ones it
    /// uses).
    pub global_order: Vec<usize>,
    /// The number of elements of every `[value; count]`, by the span of the count.
    pub counts: HashMap<(usize, usize), usize>,
    /// Size in bytes of the element of every pointer cast `(u32*)addr`, by
    /// the span of the cast (0 when the interpreter does not know it).
    /// The slices made from a raw pointer (`p[0..<n]`), by the span of the pointer.
    pub ptr_slices: HashSet<(usize, usize)>,
    pub ptr_sizes: HashMap<(usize, usize), u64>,
    /// Casts between pointer types: the type pointed to before and after.
    pub ptr_retypes: HashMap<(usize, usize), (Type, Type)>,
    /// Casts of a pointer to an array to a pointer to its first element: the length.
    pub ptr_elems: HashMap<(usize, usize), ConstArg>,
    /// The names of the types in `ptr_retypes`, for messages.
    pub type_names: HashMap<Type, String>,
    /// The fields of every union (by its name without type arguments): an empty
    /// value, and the type when it is a number, `char` or `bool`.
    pub unions: HashMap<String, Vec<(EmptyShape, Option<Type>)>>,
    /// Values of the constant parameters (`i32 N`) of calls of generic
    /// functions, by the span of the call.
    pub generic_args: HashMap<(usize, usize), Vec<(String, ConstArg)>>,
    /// The same for the calls in the values of the globals made from constants of
    /// types, by the name of the global.
    pub global_args: HashMap<String, HashMap<(usize, usize), Vec<(String, ConstArg)>>>,
    /// The types of the values given to a pack (a call of a variadic function), by the span of the value.
    pub pack_types: HashMap<(usize, usize), Type>,
    /// For the `const { }` blocks: the type of every value given to a pack, by the span of
    /// the value, and the types of the type parameters of a call, by its span.
    pub arg_traits: HashMap<(usize, usize), KnownType>,
    pub call_traits: HashMap<(usize, usize), Vec<(String, KnownType)>>,
    /// Calls of generic code → its type parameters with the types found for them
    /// (`x := try seq.next()` cannot tell them from the arguments alone).
    pub call_types: HashMap<(usize, usize), Vec<(String, TypeExpr)>>,
    /// Calls whose type parameters come from a bound and not only from the values
    /// (`args_from_bounds`), so `call_types` decides.
    pub bound_types: HashSet<(usize, usize)>,
    /// Variants of generic enums written without their type (`None`, `Tree::Leaf`), by
    /// the span: the type found for them.
    pub variant_types: HashMap<(usize, usize), TypeExpr>,
    /// Uses of a constant parameter `N` as a value, by span: its name and type.
    /// Lengths that had to be computed, by place (see const_lens.rs).
    pub lengths: HashMap<String, i128>,
    pub const_uses: HashMap<(usize, usize), (String, Type)>,
    /// `[value; N]` with a constant parameter as the count, by the span of the count.
    pub param_counts: HashMap<(usize, usize), String>,
    /// For methods (`Name::method`) of a generic `impl` with constant parameters:
    /// each parameter's name and the field of `this` whose length is its value.
    pub method_consts: HashMap<String, Vec<(String, usize)>>,
    /// Calls of generic code that returns a borrow in general but a copy for
    /// the types of this call (`T fn first<T>(T a, T b)` with `T` = `i32`).
    pub value_results: HashSet<(usize, usize)>,
    /// Calls of generic code that returns `&T` where the type here is borrowed
    /// without a type of its own (`T` = `Player`: the call gives a `mut Player`).
    pub ref_rets: HashSet<(usize, usize)>,
    /// Expressions and names of a type `&T` / `&mut T`.
    pub amp_uses: HashSet<(usize, usize)>,
    /// Methods that use the default body of a trait: `Shape::describe` → `Named::describe`.
    pub default_methods: Vec<(String, String)>,
    /// `[G<T>]` → `T`: the parameters of the impls whose trait has these arguments
    /// (what stands after the name of their methods), when the trait's arguments use them.
    pub variant_params: HashMap<String, Vec<String>>,
    /// `foreach` over a value with `impl Iterable`: the loop goes through `x.iter()`
    /// (by the span of the expression after `in`).
    pub iter_calls: HashSet<(usize, usize)>,
    /// Calls of trait methods of a slice type (`bytes.asBytes()` with `impl AsBytes for u8[]`):
    /// the slice type's name in the impl (`u8[]`), by the span of the method name.
    pub slice_methods: HashMap<(usize, usize), String>,
    /// The targets of impls for every slice as written (`T[]` of `impl<T> X for T[]`).
    pub slice_owners: HashSet<String>,
    /// The tuple types of impls: as written (the type in the full names of the
    /// methods) and what a value of the type looks like.
    pub tuple_owners: Vec<(String, crate::types::Shape)>,
    /// Method calls on a value of a type parameter that may be a tuple with an impl:
    /// the parameter, by the span of the method name.
    pub recv_params: HashMap<(usize, usize), String>,
    /// Methods of blanket impls (`impl<T> Borrow<T> for T`): the method's name
    /// (`borrow[T]`) and the impl's target as written (`T`).
    pub blanket_methods: HashMap<String, String>,
    /// Enums whose type is passed at run time (trait `Enum`), by number.
    pub rt_enums: Vec<String>,
    /// Their sizes in bytes (estimated; only with `--heap-limit` / `--heap-stats`).
    pub rt_sizes: HashMap<String, u64>,
    /// The parameters of generic structs and enums by name (`std::heap::List` → `[T]`),
    /// for `T::default()` with `T = List<i32>` at run time.
    pub type_params: HashMap<String, Vec<String>>,
    /// `Color::count()`, `E::fromIndex(i)` by span: the function, the enum (or
    /// the type parameter, when the flag is set).
    pub enum_statics: HashMap<(usize, usize), (String, String, bool)>,
    /// Calls that know only the trait of the method: `generic_args` has the names of the
    /// type parameters that the trait gives them.
    pub trait_calls: HashSet<(usize, usize)>,
    /// `T::make()` – a trait method without `this` of a type parameter: the parameter's name (by span).
    pub trait_statics: HashMap<(usize, usize), String>,
    /// `string::format(...)`, `i32::default()`: a function of a built-in type from an
    /// `impl` (of a trait), by the span of the call: its name (`string::format`).
    pub builtin_statics: HashMap<(usize, usize), String>,
    /// A method of a generic trait called on a type parameter (`x.scale(2.0)`
    /// with `T : Scale<f64>`): by the call's span, the trait's arguments as
    /// written in the impl's method names (`f64`), when they are known here.
    pub variant_hints: HashMap<(usize, usize), String>,
    /// For a trait with default types (`x.equals(y)` with `T : Equatable<U>`), next to
    /// `variant_hints`: its default arguments (`T`). When both are the same type while
    /// the program runs, the method of the plain trait is called.
    pub variant_defaults: HashMap<(usize, usize), String>,
    /// The methods of traits whose parameters all have a default type.
    pub default_trait_methods: HashSet<String>,
    /// Struct literals of structs with `Enum` type parameters: the types, kept
    /// in the value after its fields (by the span of the literal).
    pub struct_targs: HashMap<(usize, usize), Vec<ConstArg>>,
    /// Spans of local variables where their value is given away (`own x`,
    /// `return x`, `match (r)`, `x.take()` with `own this`): the interpreter
    /// empties the variable there, so its value is not cleaned up twice.
    pub moves: HashSet<(usize, usize)>,
    /// Lambdas that use variables from outside, by their span.
    pub closures: HashMap<(usize, usize), ClosureInfo>,
    /// Uses of a variable in a lambda that keeps only a part of it (`p.pos` of `p.pos.x`):
    /// the part, by the span of the variable. See `capture_parts`.
    pub capture_uses: HashMap<(usize, usize), Vec<String>>,
    /// `button.onClick()` where `onClick` is a field: by the span of its name.
    pub field_calls: HashSet<(usize, usize)>,
    /// Types and called methods, for `prove.rs`.
    pub types: ExprTypes,
    /// The conditions of all contracts, checked (`None`: the program has none).
    pub contracts: Option<Box<ContractInfo>>,
    /// Calls of functions with `req` where it was proven (by the span of the call):
    /// the function need not check it. Every other call is checked at run time.
    pub proven_calls: HashMap<(usize, usize), String>,
    /// `a[i]` (by the span of `i`) and `a[x..y]` (by its own span) proven to be
    /// in range: no check at run time.
    pub proven_indexes: HashSet<(usize, usize)>,
}

impl Info {
    /// Whether `req` of the function `name` (`max<i32>`) was proven for its call at `at`.
    /// (The compiler can call another function at the same place, e.g. `deref`.)
    pub fn is_proven(&self, name: &str, at: &Span) -> bool {
        let name = name.split('<').next().unwrap_or(name);
        self.proven_calls.get(&(at.start, at.end)).is_some_and(|n| name.rsplit("::").next() == Some(n))
    }
}

/// A type as the `const { }` blocks see it: its name and which of the traits that
/// `if const (T : Trait)` asks for it has.
#[derive(Debug, Clone)]
pub struct KnownType {
    pub name: String,
    pub param: bool,
    pub traits: Vec<String>,
}

/// What the checker found out about expressions.
#[derive(Debug, Clone, Default)]
pub struct ExprTypes {
    /// By place and form of the expression (`(x)` and `*x` put in by the compiler can
    /// have the place of `x`). `None`: checked with different types.
    exprs: HashMap<(usize, usize, std::mem::Discriminant<Expr>), Option<Ty>>,
    /// Variables and parameters, by the span of the name where they are declared.
    pub vars: HashMap<(usize, usize), Ty>,
    /// The method a call means (`Counter::add`), by the span of its name.
    pub methods: HashMap<(usize, usize), Option<String>>,
}

impl ExprTypes {
    fn note(&mut self, e: &Spanned<Expr>, t: Ty) {
        let known = self.exprs.entry((e.1.start, e.1.end, std::mem::discriminant(&e.0))).or_insert(Some(t));
        if *known != Some(t) {
            // A borrow and a value of the same type are the same for proofs.
            *known = known.filter(|k| k.base == t.base).map(|k| if k.is_ref() { k } else { t });
        }
    }

    pub fn of(&self, e: &Spanned<Expr>) -> Option<Ty> {
        self.exprs.get(&(e.1.start, e.1.end, std::mem::discriminant(&e.0))).copied().flatten().filter(|t| !t.is_unknown())
    }
}

/// An enum as the interpreter sees it.
#[derive(Debug, Clone)]
pub struct EnumRt {
    pub name: String,
    pub variants: Vec<VariantRt>,
    /// The number type of the values (`u8` in `enum Status : u8`).
    pub repr: Type,
    /// The variant used by `(Status)n` when `n` is not the value of any variant.
    pub default: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct VariantRt {
    pub name: String,
    /// The number of the variant (only enums without data have numbers that can be seen).
    pub value: i128,
    /// `None` for `Red` and `Circle(f32)`; the field names for `Rect { f32 w, f32 h }`.
    pub fields: Option<Vec<String>>,
    /// Whether the variant carries data in `( )`.
    pub tuple: bool,
}

impl EnumRt {
    pub fn variant(&self, name: &str) -> usize {
        self.variants
            .iter()
            .position(|v| v.name == name)
            .expect("checker guarantees the variant exists")
    }
}

/// Names of variables that may still be used later, per statement.
type Live = HashSet<String>;

/// How the result of an expression is used.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ctx {
    /// Only read (operands, conditions, `print`).
    Read,
    /// Bound to a name that may borrow: `v := x`, a read parameter, `v = x` on a
    /// borrow, `return` in a `ref` function. An existing variable of a move type
    /// is borrowed here; `mut x` lends it for changing; `own x` moves it.
    Bind,
    /// Stored in an owner (owned variable, field, `own` parameter, `replace`):
    /// the value must be owned – a new value, a copy type or `own x`.
    Own,
    /// Returned from a function: like `Own`, but a local owner is moved implicitly.
    Return,
}

#[derive(Clone, Debug, PartialEq)]
enum VarState {
    Ok,
    Moved(Span),
    MaybeMoved(Span),
    /// Declared without a value (`i32 x;`), not set yet; the span is the declaration.
    Unset(Span),
    /// Set on some paths only (in one branch of an `if`, or in a loop).
    MaybeUnset(Span),
    /// Some fields were given away (`p.name.intoBytes()`, `own p.name`): the
    /// other fields can still be used, the whole value not (like Rust).
    Partial(Vec<PartMove>),
    /// Borrows a variable that has ended (it was declared in a block that is
    /// over): the name of that variable and where it was declared.
    Dangling(String, Span),
}

/// A field given away out of a variable: its path (`["pos", "name"]`).
#[derive(Clone, Debug, PartialEq)]
struct PartMove {
    path: Vec<String>,
    at: Span,
    /// Given away only on some paths (in a branch, in a loop).
    maybe: bool,
}

/// The name of the variable a place made of fields and indexes starts with.
fn field_chain_root(e: &Expr) -> Option<String> {
    match e {
        Expr::Var(n) => Some(n.clone()),
        Expr::Field { base, .. } | Expr::Index { base, .. } => field_chain_root(&base.0),
        Expr::Deref(inner) => field_chain_root(&inner.0),
        _ => None,
    }
}

/// Whether one path of fields starts with the other.
fn path_prefix(a: &[String], b: &[String]) -> bool {
    a.len() <= b.len() && a.iter().zip(b).all(|(x, y)| x == y)
}

/// The variable at the start of a place made of fields (`p.pos.x`), with the
/// path of fields that belongs to it. Fields after an index or `*` belong to an
/// element, so they are left out (`p.items[0].name` gives `["items"]`).
fn field_chain(e: &Expr) -> Option<(Span, Vec<String>)> {
    let mut names: Vec<String> = Vec::new();
    let mut cur = e;
    loop {
        match cur {
            Expr::Field { base, field } => {
                names.push(field.0.clone());
                if let Expr::Var(_) = base.0 {
                    names.reverse();
                    return Some((base.1.clone(), names));
                }
                cur = &base.0;
            }
            Expr::Index { base, .. } => {
                names.clear();
                if let Expr::Var(_) = base.0 {
                    return Some((base.1.clone(), names));
                }
                cur = &base.0;
            }
            Expr::Deref(inner) => {
                names.clear();
                if let Expr::Var(_) = inner.0 {
                    return Some((inner.1.clone(), names));
                }
                cur = &inner.0;
            }
            _ => return None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Read,
    Write,
    Move,
    Borrow,
    BorrowMut,
    /// `&x`
    Addr,
    /// `&mut x`
    AddrMut,
}

/// An active borrow of a local variable or of a part of it.
#[derive(Clone, Debug)]
struct Loan {
    id: usize,
    /// The borrowed variable.
    target: usize,
    /// The borrowed part of it (see `part_of`); empty: all of it.
    part: Vec<String>,
    mutable: bool,
    /// The variable holding the borrow; `None` while it is a function argument.
    holder: Option<usize>,
    span: Span,
    /// The target is itself a borrow (see [`Origin::Local`]).
    reborrow: bool,
    /// The lifetime of the type of the holder it belongs to.
    lt: lifetimes::Lt,
    /// The holder owns a value whose clean-up may use the borrow (it, or a part
    /// of it, has `Drop`): the borrow lasts until that value is gone.
    dropped: bool,
}

/// What a borrow points to.
#[derive(Clone, Debug)]
enum Origin {
    /// A local variable of the current function. `reborrow` marks a borrow of a
    /// variable that is itself a borrow (it only keeps that variable from being
    /// used meanwhile; the real target is in the other origins).
    Local {
        target: usize,
        part: Vec<String>,
        mutable: bool,
        span: Span,
        reborrow: bool,
        lt: lifetimes::Lt,
    },
    /// Something the caller lent to this function through parameters: bit 0
    /// is `this`, bit `i + 1` the parameter `i` (for the rules of what a
    /// function may return, like Rust's lifetime elision). Like above with the
    /// lifetime of the type of the value that holds it.
    Param(u64, lifetimes::Lt),
    /// A temporary value (a struct literal, the result of a call): it lives
    /// only until the end of the statement (`;`), like in Rust.
    Temp(Span),
}

struct Var {
    name: String,
    /// `reference` is `Shared` / `Mut` when the variable is a borrow.
    ty: Ty,
    /// Locals: declared `mut` (an owner can be changed, a borrow can be pointed
    /// elsewhere). `own` parameters are always changeable.
    mutable: bool,
    decl: Span,
    /// `Some(mode)` for parameters and `this`.
    param: Option<Mode>,
    /// The variable (a borrow) may point to something the caller lent.
    from_param: bool,
    /// Which parameters that is (bits as in `Origin::Param`).
    param_bits: u64,
    /// Those of them whose lifetime in the type of the variable is known.
    param_marks: Vec<(u64, lifetimes::Lt)>,
    /// Declared in the header of a `for` loop.
    for_init: bool,
    /// The variable of a `foreach` loop.
    loop_var: bool,
    /// `Some(kind)` for a global variable (`Const` also for a `const` inside a function).
    global: Option<GlobalKind>,
    /// Declared without a value (`i32 x;`).
    deferred: bool,
    /// Declared from a bare integer literal without a type (`mut i := 0;`):
    /// like Rust, its type may still come from how it is used.
    lit: bool,
}

/// A call of a function with `const` parameters or a pack (`println("{0}", x)`).
#[derive(Debug, Clone)]
pub struct ConstCall {
    /// The function the call is in (`main`, `Type::method`).
    pub caller: String,
    pub callee: String,
    pub args: Vec<Spanned<Expr>>,
    pub span: Span,
}

/// A global variable as the checker sees it.
struct GlobalInfo {
    name: String,
    kind: GlobalKind,
    ty: Ty,
    decl: Span,
}

/// What a function may do with global variables (including the functions it calls).
#[derive(Clone, Default, PartialEq)]
struct Effects {
    /// Globals it reads.
    reads: HashSet<String>,
    /// Globals it changes (or lends for changing).
    writes: HashSet<String>,
    /// Functions it calls (keys of `Checker::effects`).
    calls: HashSet<String>,
    /// It calls a function value, which may do anything.
    unknown: bool,
    /// It prints.
    io: bool,
}

impl Effects {
    fn anything() -> Effects {
        Effects {
            unknown: true,
            ..Effects::default()
        }
    }
}

struct FuncSig {
    params: Vec<Ty>,
    ret: Ty,
}

struct StructInfo {
    name: String,
    fields: Vec<(String, Ty)>,
}

/// The data a variant carries, as types.
#[derive(Clone)]
enum VKind {
    Unit,
    Tuple(Vec<Ty>),
    Named(Vec<(String, Ty)>),
}

#[derive(Clone)]
struct VariantInfo {
    name: String,
    kind: VKind,
    value: i128,
}

struct EnumInfo {
    name: String,
    variants: Vec<VariantInfo>,
    /// Whether some variant carries data.
    has_data: bool,
    repr: Type,
    default: Option<usize>,
}

/// `Shape.` before a variant in messages; nothing for the built-in `Option` (`Some(x)`, `None`).
fn variant_prefix(e: &str) -> String {
    if e == "Option" {
        String::new()
    } else {
        format!("{e}::")
    }
}

/// A value of a variant, for messages: `Shape::Circle(0.0)`, `Shape::Rect { w = 0.0, h = 0.0 }`.
fn variant_value_example(e: &str, v: &VariantInfo) -> String {
    match &v.kind {
        VKind::Unit => format!("{}{}", variant_prefix(e), v.name),
        VKind::Tuple(ts) => {
            let vals: Vec<String> = ts.iter().map(|t| sample_value(t.base)).collect();
            format!("{}{}({})", variant_prefix(e), v.name, vals.join(", "))
        }
        VKind::Named(fs) => {
            let vals: Vec<String> = fs.iter().map(|f| format!("{} = {}", f.0, sample_value(f.1.base))).collect();
            format!("{}{} {{ {} }}", variant_prefix(e), v.name, vals.join(", "))
        }
    }
}

/// How a variant is matched, for messages: `Shape::Circle(a)`, `Shape::Rect { w, h }`.
fn variant_example(e: &str, v: &VariantInfo) -> String {
    match &v.kind {
        VKind::Unit => format!("{}{}", variant_prefix(e), v.name),
        VKind::Tuple(ts) => {
            let names: Vec<String> = (0..ts.len()).map(|i| ["a", "b", "c", "d", "e", "f"].get(i).unwrap_or(&"x").to_string()).collect();
            format!("{}{}({})", variant_prefix(e), v.name, names.join(", "))
        }
        VKind::Named(fs) => {
            let names: Vec<&str> = fs.iter().map(|f| f.0.as_str()).collect();
            format!("{}{} {{ {} }}", variant_prefix(e), v.name, names.join(", "))
        }
    }
}

#[derive(Clone)]
struct MethodSig {
    receiver: Option<Mode>,
    params: Vec<Ty>,
    ret: Ty,
}

/// Where a place (variable or field path) lives.
struct PlaceInfo {
    /// The variable at the start of the place.
    root: usize,
    /// The part of it the place is (see `part_of`).
    part: Vec<String>,
    /// Type of the whole place (always a value type).
    ty: Ty,
    /// The place is reached through a field that keeps a borrow
    /// (`e.p.score` with `&'a mut Player p;`).
    via_borrow: bool,
    /// ... and one of these fields keeps it only for reading.
    via_read: bool,
    /// The packed struct the place lies in, so its address may be unaligned.
    packed: Option<Type>,
}

/// A `match` with a value being checked: what its arms must give, and what they gave.
#[derive(Clone)]
struct Yield {
    key: (usize, usize),
    expected: Option<Ty>,
    /// The values must have the type `expected` (else it is only a hint).
    strict: bool,
    ctx: Ctx,
    /// The markers `own` / `mut` need not be written (the value is only read).
    optional: bool,
    /// The value gets an owner here (see `own_lit_site`).
    own: bool,
    /// `return match ...;`: the type of the function.
    ret: Option<Ty>,
    mut_arg: bool,
    ret_mut: bool,
    /// A hidden variable that holds what the values borrow.
    holder: usize,
    /// The values: type, place, and whether it is a number without a type of its own.
    got: Vec<(Ty, Span, bool)>,
    /// The arms that go on without a value: the pattern, and the last expression of the
    /// block when it has a value but a `;` after it.
    silent: Vec<(Span, Option<Span>)>,
    /// The place of the value checked last.
    tail: (usize, usize),
}

/// Saved ownership and borrow state, for branches and loops.
#[derive(Clone)]
struct Snapshot {
    states: Vec<VarState>,
    loans: Vec<Loan>,
    /// Whether each variable owns or borrows: `=` can change it.
    kinds: Vec<RefKind>,
}

/// The loop being checked: the states in which `break` and `continue` leave the body.
#[derive(Clone)]
struct LoopCtx {
    breaks: Option<Snapshot>,
    continues: Option<Snapshot>,
    /// Variables with this index or higher are declared inside the loop body.
    body_vars: usize,
}

/// After branches: a variable that may be a borrow is treated as one, and one
/// that may be only a read borrow as a read borrow.
fn merge_kind(a: RefKind, b: RefKind) -> RefKind {
    match (a, b) {
        (RefKind::Shared, _) | (_, RefKind::Shared) => RefKind::Shared,
        (RefKind::Mut, _) | (_, RefKind::Mut) => RefKind::Mut,
        _ => RefKind::None,
    }
}

/// Built-in methods every value has.
const BUILTIN_METHODS: [&str; 1] = ["copy"];

/// `Origin::Param` bits: bit 0 is `this`, bit i + 1 parameter i (a borrow of
/// it); the same bits 32 higher stand for what they hold (`this.text` of a
/// struct with a `string` field), which may live longer than the borrow.
const CONTENTS: u64 = 1 << 32;
const CONTENTS_MASK: u64 = 0xFFFF_FFFF << 32;
/// In a lambda (which has no `this`), bit 0 stands for the variables from outside.
const CLOSURE_BIT: u64 = 1;

/// What the signature in a trait says about the result of a method.
#[derive(Debug, Clone)]
struct TraitRet {
    /// `Visitor::visitStr`, for messages.
    name: String,
    /// The lifetimes written there.
    tie: Option<lifetimes::Tie>,
    /// The parameters whose types there are the types of the trait (`Self`, `T` of
    /// `trait From<T>`): what they hold may be in the result (bits as in `Origin::Param`).
    holds: u64,
}

/// How to change a copied value in place, for a hint: `n += 1;` for a
/// number, `s = "...";` for text, `x = ...;` otherwise.
fn direct_write(text: &str, t: Type) -> String {
    if t.is_int() || t.is_float() {
        format!("{text} += 1;")
    } else if t == Type::Str {
        format!("{text} = \"...\";")
    } else {
        format!("{text} = ...;")
    }
}

/// Whether `$` is used in `e` (not inside an inner `[ ]`, which has its own).
fn has_dollar(e: &Expr) -> bool {
    match e {
        Expr::Dollar => true,
        Expr::Binary(a, _, b) => has_dollar(&a.0) || has_dollar(&b.0),
        Expr::Unary(_, a) | Expr::Cast { inner: a, .. } => has_dollar(&a.0),
        Expr::Ternary(a, b, c) => has_dollar(&a.0) || has_dollar(&b.0) || has_dollar(&c.0),
        Expr::Call(_, args) => args.iter().any(|a| has_dollar(&a.0)),
        Expr::MethodCall { recv, args, .. } => has_dollar(&recv.0) || args.iter().any(|a| has_dollar(&a.0)),
        _ => false,
    }
}

/// `p.a.b` – fields only, starting at a variable.
fn pure_field_root(e: &Expr) -> Option<&str> {
    match e {
        Expr::Var(n) => Some(n),
        Expr::Field { base, .. } => pure_field_root(&base.0),
        _ => None,
    }
}

struct Checker<'p> {
    /// The program as it was written (the bodies in `check_with` can be conditions of
    /// contracts), for the lengths that have to be computed (see const_lens.rs).
    source: &'p Program,
    /// The computed lengths, by place.
    lengths: HashMap<String, i128>,
    /// The type whose fields are being resolved.
    fields_of: Option<String>,
    /// This is the small program of a length: only what runs when compiling is checked.
    in_part: bool,
    /// The `const`s inside the functions checked so far.
    local_const_decls: HashMap<usize, const_lens::LocalConst>,
    /// Types found for variables declared from a bare integer literal (see `check_hinted`).
    lit_hints: LitHints,
    /// Uses that need another integer type for such a variable.
    lit_found: Vec<((usize, usize), Type)>,
    /// The span of such a variable while a value is assigned to it.
    lit_target: Option<(usize, usize)>,
    /// Resolved type aliases; `None` when the alias itself is broken.
    aliases: HashMap<String, Option<Ty>>,
    alias_decls: HashMap<String, TypeAlias>,
    /// Aliases currently being resolved, to detect cycles.
    resolving: Vec<String>,
    struct_ids: HashMap<String, usize>,
    structs: HashMap<usize, StructInfo>,
    enum_ids: HashMap<String, usize>,
    enums: HashMap<usize, EnumInfo>,
    methods: HashMap<(usize, String), MethodSig>,
    sigs: HashMap<String, FuncSig>,
    /// `extern "C"` functions (called only in `unsafe`).
    c_fns: HashSet<String>,
    /// `unsafe fn` functions and methods (`Type::name`, `Trait::name`).
    unsafe_fns: HashSet<String>,
    /// `extern "C"` functions with `...` at the end (`printf`).
    c_variadic: HashSet<String>,
    /// Set for the call of such a function (extra arguments are allowed).
    variadic_call: bool,
    /// Arguments of a method call whose type is a type parameter of that method alone:
    /// `this` cannot keep them.
    free_args: HashMap<(usize, usize), HashSet<usize>>,
    /// Those of them of which the result has nothing.
    unheld_args: HashMap<(usize, usize), HashSet<usize>>,
    /// Set while the callee of a call is checked (a C function may be named there).
    in_callee: bool,
    /// `extern "C"` structs (laid out like in C).
    c_structs: HashSet<String>,
    /// The next place is only the operand of `&raw const` / `&raw mut`.
    raw_place: bool,
    /// The `*p` of `&raw const *p`, which needs no `unsafe`.
    raw_deref: Option<(usize, usize)>,
    /// Type of every named function (and `Type::name` function), for use as a value.
    fn_types: HashMap<String, Ty>,
    /// The variables from outside for the body of the lambda checked next, with
    /// their number there.
    outer_captures: Vec<(Var, VarState, usize)>,
    /// What the body of the lambda being checked does with the variables from outside.
    captured: HashMap<usize, closures::CaptureUse>,
    /// The lambda being checked returns a borrow of what it uses from outside.
    closure_lends: Option<Span>,
    /// What the closure called now borrows, when its result may borrow it.
    callee_carried: Option<Vec<Origin>>,
    /// The types of closures by the span of the lambda.
    closures: HashMap<(usize, usize), Type>,
    capture_from: CaptureFrom,
    capture_uses: HashMap<(usize, usize), Vec<String>>,
    /// See `Info::field_calls`.
    field_calls: HashSet<(usize, usize)>,
    /// The type arguments of the `impl` of the method called now, for its bounds.
    outer_env: Option<generics::Env>,
    /// The type arguments written in the call that is checked next (`next<ToHost>()`),
    /// for `infer_generic_env`; it finds the rest.
    given_env: Option<generics::Env>,
    /// Calls `x.name<...>(...)` (by the span of the name) whose type arguments were used.
    targs_used: HashSet<(usize, usize)>,
    scopes: Vec<HashMap<String, usize>>,
    vars: Vec<Var>,
    /// Ownership state of every variable, indexed like `vars`.
    states: Vec<VarState>,
    loans: Vec<Loan>,
    next_loan: usize,
    /// Liveness of the current function, keyed by statement span.
    live: HashMap<(usize, usize), Live>,
    ret_ty: Ty,
    /// The parameters a returned borrow may come from (bits as in `Origin::Param`).
    ret_source: u64,
    /// The lifetimes written on the result, when the signature names them.
    ret_named: Option<Vec<String>>,
    /// The type parameters that `this` brings to the signature being checked (see `shared`).
    this_names: Vec<String>,
    /// The method being checked is from an `impl` of a trait: what the trait's signature says.
    ret_trait: Option<TraitRet>,
    /// What the signatures in traits say about the results (`Visitor::visitStr`), also under
    /// the names of the methods from their impls (`NameVisitor::visitStr`).
    trait_rets: HashMap<String, TraitRet>,
    /// Lifetimes written on types (`&'a Player`, `string<'a>`), by the place of the type.
    lifetimes: HashMap<(usize, usize), crate::ast::LtNote>,
    /// The lifetimes of the structs and enums (`string<'src> text;`).
    lt_decls: lifetimes::LtDecls,
    /// Bits for what the parameters of the function hold with each lifetime of their types.
    lt_slots: Vec<lifetimes::Slot>,
    /// The lifetimes in the signature that such bits, and those of the parameters, stand for.
    lt_names: Vec<(u64, Vec<String>)>,
    /// The lifetimes on the result, as in `ret_named`.
    ret_use: Option<lifetimes::LtUse>,
    /// The lifetimes of the struct whose `impl` is being checked.
    self_lts: Vec<String>,
    /// All lifetimes named in the header of the `impl` or the trait being checked.
    scope_lts: Vec<String>,
    /// Functions and methods (`Lexer::next`) with lifetimes written on the result.
    ties: HashMap<String, lifetimes::Tie>,
    /// The function a call being checked calls (`ties`).
    call_key: Option<String>,
    /// Reads of a field of a parameter that hold text (`this.text`): they give
    /// what the parameter holds, not a borrow of it.
    field_contents: HashSet<(usize, usize)>,
    /// Lifetime mistakes already reported (generic code is checked once per use).
    lt_reported: HashSet<(usize, usize)>,
    /// The next call has a receiver whose borrow for changing starts after its arguments.
    two_phase: bool,
    /// The parameters that lend something to the function: bit and name.
    lenders: Vec<(u64, String)>,
    /// What the result of a call borrows when it may hold borrowed text (by span of the call).
    call_carried: HashMap<(usize, usize), Vec<Origin>>,
    /// Places lent where a borrow is kept (`t` in `Token { text = t }` with a
    /// `String t`, `Some(this.x)`): what that borrow points to, by the span of the place.
    lent_carried: HashMap<(usize, usize), Vec<Origin>>,
    /// Calls whose receiver was reached through `Deref` (the method of the value inside).
    deref_recv: HashSet<(usize, usize)>,
    /// The receiver of the method call being checked, when the method borrows `this`.
    call_recv: HashMap<(usize, usize), (Spanned<Expr>, Type, Span, bool)>,
    errors: Vec<Diag>,
    lit_types: Noted<Type>,
    borrows: Noted<()>,
    slice_refs: HashSet<(usize, usize)>,
    const_copies: HashSet<(usize, usize)>,
    warnings: Vec<Diag>,
    /// `None`: nobody asks (see `Info::picked`).
    picked: Option<Picked>,
    /// `&mk()[0..1]`: the array is a new value, which lives for the statement.
    /// Holds the type of the elements, when it is known from the context.
    temp_slice: Option<Option<Type>>,
    /// Whether `this` of the method being checked is a `&T` (`&this`).
    this_amp: bool,
    kept_borrows: HashSet<(usize, usize)>,
    borrow_fields: HashSet<(String, String)>,
    borrow_types: HashSet<(usize, usize)>,
    /// What the receiver of an `own this` call kept (by call span).
    own_recv_kept: HashMap<(usize, usize), Vec<Origin>>,
    /// Those of them whose type borrows whatever its type arguments are.
    own_recv_alone: HashSet<(usize, usize)>,
    write_through: HashSet<(usize, usize)>,
    /// Checking the argument of a `mut` parameter: `mut x` may lend a copy type.
    mut_arg: bool,
    /// An expression where a call needs no `own` / `mut` marker (an argument
    /// of a read-only parameter, a returned borrow).
    marker_optional: Option<(usize, usize)>,
    /// See `Info::lent_matches`.
    lent_matches: HashSet<(usize, usize)>,
    /// See `Info::match_types`.
    match_types: HashMap<(usize, usize), TypeExpr>,
    /// The `match` expressions around the arm being checked.
    yields: Vec<Yield>,
    /// The `match` to be checked against its expected type (see `check_expr_expect`).
    match_strict: Option<(usize, usize)>,
    /// The `match` in `return match ...;` and the type of the function.
    match_ret: Option<((usize, usize), Ty)>,
    /// The `match` whose arms all leave, checked last.
    match_left: Option<(usize, usize)>,
    /// Inside the condition or the step of a loop: `break` belongs to no loop there.
    loop_head: bool,
    /// The next call checked is the receiver of a method (`b.add(1).add(2)`):
    /// a `mut` borrow it returns stays a borrow.
    chain_recv: bool,
    /// The value of a place that gives a new value an owner (`p := ...`,
    /// `p = ...`, `t.leader = ...`, an `own` argument): a literal of a move
    /// type is marked `own` there (`p := own Player { ... }`).
    own_lit_site: Option<(usize, usize)>,
    /// The type of the value at `own_lit_site`, once checked.
    own_lit_ty: Option<Ty>,
    /// The fields used after a variable (`p.pos.x` gives `["pos", "x"]` for
    /// the span of `p`): a variable with some fields given away can still be
    /// used for its other fields.
    part_hint: HashMap<(usize, usize), Vec<String>>,
    /// The variable at the start of the place being checked and the part of it that is
    /// used (see `enter_part`).
    used_part: Option<((usize, usize), Vec<String>)>,
    /// `resolve_place` is for the target of `=`.
    assign_target: bool,
    /// `resolve_place` decides itself whether a field of a union needs `unsafe`.
    union_quiet: bool,
    /// Origins of the borrow produced by the last checked expression.
    origins: Vec<Origin>,
    builtins: HashSet<(usize, usize)>,
    /// Loops around the statement being checked, innermost last.
    loops: Vec<LoopCtx>,
    /// How many `[ ]` of arrays enclose the expression being checked (`$` is allowed inside).
    dollar: usize,
    /// A place (by span) that is borrowed even though its type is copied
    /// otherwise: an array passed as a slice `i32[]`.
    borrow_copy_at: Option<(usize, usize)>,
    /// Declarations of global variables by name (needed before their types are known,
    /// for array lengths such as `i32[MAX]`).
    global_decls: HashMap<String, GlobalDecl>,
    globals: Vec<GlobalInfo>,
    global_ids: HashMap<String, usize>,
    /// Values of integer constants, computed when first needed (`None`: not computable).
    const_ints: HashMap<String, Option<i128>>,
    /// Constants being computed, to stop on cycles.
    const_stack: Vec<String>,
    /// Effects of every function (`name`, methods as `Type::name`), with those of called functions.
    effects: HashMap<String, Effects>,
    /// Keys of all methods with a given name, in all `impl` blocks.
    expr_types: ExprTypes,
    method_keys: HashMap<String, Vec<String>>,
    /// Names of methods that take `mut this` or `own this` somewhere.
    mut_methods: HashSet<String>,
    /// Effects of the function about to be called by `call_with`.
    call_effects: Option<Effects>,
    /// Set while checking code that runs when compiling (a `const fn`, the value
    /// of a `const` or a `static`); says what it is, for messages.
    const_ctx: Option<&'static str>,
    /// Inside the value of a `const` or a `static`.
    global_value: bool,
    /// `const fn` functions and methods (keys like `effects`).
    const_fns: HashSet<String>,
    /// Integer values of `const`s declared inside the function being checked, by variable id.
    local_const_ints: HashMap<usize, Option<i128>>,
    /// Values of `[value; count]` counts, by span.
    counts: HashMap<(usize, usize), usize>,
    /// How many `unsafe { }` blocks enclose the code being checked.
    unsafe_depth: usize,
    /// The program uses `sizeOf<T>()` (see `Program::asks_sizes`).
    asks_sizes: bool,
    /// The traits that `if const (T : Trait)` asks for.
    asks_traits: std::collections::BTreeSet<String>,
    /// See `Info::arg_traits` and `Info::call_traits`.
    arg_traits: HashMap<(usize, usize), KnownType>,
    call_traits: HashMap<(usize, usize), Vec<(String, KnownType)>>,
    /// Checking the result of `out(reg) x` of `asm` (written as `x = undefined`).
    asm_out: bool,
    asm_out_ty: Option<Type>,
    ptr_slices: HashSet<(usize, usize)>,
    ptr_sizes: HashMap<(usize, usize), u64>,
    ptr_retypes: HashMap<(usize, usize), (Type, Type)>,
    ptr_elems: HashMap<(usize, usize), ConstArg>,
    type_names: HashMap<Type, String>,
    // ----- generics -----
    /// Names of type and constant parameters in the code being checked, innermost last.
    generic_scope: Vec<HashMap<String, GScope>>,
    /// Methods with type parameters of their own (`File::open<P>(P path)`):
    /// the parameters and their scope, by the method's key.
    method_generics: HashMap<(usize, String), (Vec<(String, GP)>, HashMap<String, GScope>)>,
    /// `where K : Borrow<Q>` on a method about a parameter of its `impl`:
    /// by method, the parameter, the trait and its arguments (only inside that method).
    method_outer: HashMap<(usize, String), Vec<(usize, String, Vec<Type>)>>,
    /// Such bounds of the method being declared, until it is stored.
    outer_pending: Vec<(usize, String, Vec<Type>)>,
    /// Type parameters used as arguments of a generic trait in a bound
    /// (`Q` of `K : Borrow<Q>`): their types are passed where the program runs.
    hint_params: HashSet<usize>,
    generic_fns: HashMap<String, GenericFn>,
    /// Variadic functions (`void fn log<Args...>(Args... args)`): the index of the pack parameter.
    fn_packs: HashMap<String, usize>,
    /// Variables that are packs (`args` of `Args... args`) in the body being checked.
    pack_vars: HashSet<usize>,
    /// `const string fmt` parameters of the body being checked.
    const_param_vars: HashSet<usize>,
    /// `a` of `foreach (a in args)` in a `const { }` block: only its type is known.
    const_pack_items: HashSet<usize>,
    /// The function being checked (`main`, `Type::method`).
    cur_fn: String,
    const_calls: Vec<ConstCall>,
    /// Functions with `const` parameters: their positions.
    const_params: HashMap<String, Vec<usize>>,
    /// Functions whose `const string` parameter comes right before the pack
    /// (`println(const string fmt, Args... args)`): the index of that text.
    format_fns: HashMap<String, usize>,
    /// Inside `const { ... }`: the variables declared before it (ids below this)
    /// are values of the running program, which it cannot use.
    const_block_vars: Option<usize>,
    generic_structs: HashMap<String, GenericStruct>,
    /// Name of every declared struct by its number (for a generic struct: of its template).
    struct_names: HashMap<usize, String>,
    /// Structs made from generic structs, by template and arguments.
    instances: HashMap<(usize, Vec<crate::types::GArg>), usize>,
    /// Instances made before the fields of the templates were known.
    pending_instances: Vec<usize>,
    fields_ready: bool,
    too_deep: bool,
    traits: HashMap<String, TraitInfo>,
    /// `impl Trait for Struct` already declared (struct template, trait).
    trait_impls: HashMap<(usize, String), Span>,
    /// Header information of every `impl` block, by its position in the program.
    impl_infos: Vec<Option<ImplInfo>>,
    /// `where T : Convert<f64>`: the type arguments of a trait a type parameter needs.
    bound_args: HashMap<(usize, String), Vec<Type>>,
    /// `where I : Iterator<Item = T>`: the associated type a type parameter's trait
    /// must have (parameter, trait, name). `I::Item` is then simply this type.
    bound_assoc: HashMap<(usize, String, String), Type>,
    /// `T::Output`: a type parameter that stands for the associated type `Output`
    /// of trait `tr` of `T` (its id → (`T`, trait, name)).
    projections: HashMap<usize, (usize, String, String)>,
    proj_ids: HashMap<(usize, String, String), usize>,
    /// `impl Add<Vec2> for Vec2 { type Output = Vec2; }`: trait, type (template),
    /// the impl's type parameters, name and type.
    /// The last field: the trait's arguments of that impl (`[f64]` of `Mul<f64>`).
    impl_assoc: Vec<(String, usize, Vec<crate::types::GArg>, String, Type, Vec<Type>)>,
    /// `impl<T> Convert<T> for Wrap<T>`: trait, type (template), the impl's
    /// parameters (in the order of the type's) and the trait's arguments.
    impl_trait_args: Vec<(String, usize, Vec<crate::types::GArg>, Vec<Type>)>,
    /// The same by the place of the impl in the program: its parameters and the arguments.
    impl_args_at: HashMap<usize, (Vec<crate::types::GArg>, Vec<Type>)>,
    /// `(h as Pilot).fly()`: the trait, by the place of the method's name.
    chosen_trait: HashMap<(usize, usize), String>,
    /// The parameters of impls that only the trait's arguments use (`T` and `N` of
    /// `impl<T, usize N> Equatable<List<T, N>> for Text`): they stand for any type
    /// (that fits their `where`) in the arguments above.
    impl_extras: Vec<crate::types::GArg>,
    /// The `impl` block (position) of every method.
    method_impl: HashMap<(usize, String), usize>,
    /// Impls for tuple types: the trait, the tuple followed by the trait's
    /// arguments, the tuple as written, and where the impl is.
    tuple_impls: Vec<(String, Vec<Type>, String, Span)>,
    /// The tuple types of impls: as written, the type and its parameters (`(A, u16)` with `A`).
    tuple_owners: Vec<(String, Type, Vec<(String, crate::types::GArg)>)>,
    /// Methods of blanket impls: name -> (trait, the impl's target as written).
    blanket_methods: HashMap<String, (String, String)>,
    generic_args: HashMap<(usize, usize), Vec<(String, ConstArg)>>,
    global_args: HashMap<String, HashMap<(usize, usize), Vec<(String, ConstArg)>>>,
    call_types: HashMap<(usize, usize), Vec<(String, TypeExpr)>>,
    /// Calls whose type parameters come from a bound and not only from the values
    /// (`args_from_bounds`), so `call_types` decides.
    bound_types: HashSet<(usize, usize)>,
    variant_types: HashMap<(usize, usize), TypeExpr>,
    pack_types: HashMap<(usize, usize), Type>,
    const_uses: HashMap<(usize, usize), (String, Type)>,
    param_counts: HashMap<(usize, usize), String>,
    method_consts: HashMap<String, Vec<(String, usize)>>,
    value_results: HashSet<(usize, usize)>,
    ref_rets: HashSet<(usize, usize)>,
    /// Arguments of calls that must not borrow anything that may end (`where F : 'static`): which, and of what.
    static_args: HashMap<(usize, usize), (Vec<bool>, String)>,
    amp_uses: HashSet<(usize, usize)>,
    /// Calls whose result borrows only through a type parameter (`own T fn
    /// remove(mut this)` of `List<Token>`): it borrows what the values given
    /// to the call hold, like a Rust `T` that carries its own lifetime, not
    /// the receiver or the arguments themselves.
    content_results: HashSet<(usize, usize)>,
    /// The element type of `slice()` of every struct with `impl Sliceable` seen so far.
    view_cache: HashMap<usize, Type>,
    /// What a struct with `impl Deref` gives (`None`: no `Deref`).
    deref_cache: HashMap<usize, Option<Type>>,
    /// The type of `p` in `*p` when `deref_wrapper` already checked it.
    deref_peeked: Option<Ty>,
    /// The type wanted from the expression at a place (`&i32 b = r;` lends `r` only for reading).
    ref_want: Option<((usize, usize), Type)>,
    /// The next `&x` is a raw pointer (its type is only looked at).
    want_ptr: bool,
    /// The value returned next is lent for changing (`mut T fn`).
    ret_mut: bool,
    /// `mut f()` is given where a borrow `&mut T` itself is lent (`mut &mut T x`).
    mut_wants_ref: bool,
    /// Structs whose elements (`x[i]`, slices, `foreach`) are those of the value inside (`Deref`).
    deref_views: HashSet<usize>,
    /// See [`Info::derefs`].
    derefs: HashMap<(usize, usize), Vec<bool>>,
    /// Methods of one name that a type has from several traits (see same_names.rs).
    same_names: crate::same_names::SameNames,
    /// The result types of the functions of constants (see assoc_consts.rs).
    const_rets: HashSet<(usize, usize)>,
    /// See `generics::static_params`.
    static_params: HashSet<(String, usize)>,
    /// The trait of each impl of the program.
    impl_traits: Vec<Option<String>>,
    op_uses: Noted<OpUse>,
    kept_consts: op_traits::KeptConsts,
    /// `const`s declared inside functions whose value may be stored in a hidden
    /// global: by variable id, the span of the name, the type and the other such
    /// `const`s in the value.
    local_consts: HashMap<usize, ((usize, usize), Type, Vec<usize>)>,
    /// `const u8[] A = ...;` in this function whose array lives as long as the program.
    lasting_consts: HashSet<usize>,
    coercions: HashMap<(usize, usize), (usize, bool)>,
    /// First pass: places with operator traits act through them (the uses are recorded).
    op_sugar: bool,
    /// Values with `OneAccessPerStatement` used by the statement being checked: text and span.
    one_access: Vec<(String, Span)>,
    /// Receivers of method calls: a value there is not read through `Get`.
    op_recvs: HashSet<(usize, usize)>,
    /// `peek_type` only looks: a failed look reports nothing.
    peek_quiet: bool,
    /// The span of a `c++;` statement (prefix or postfix: its value is not used).
    incdec_stmt: Option<Span>,
    index_calls: HashMap<(usize, usize), String>,
    /// The key type of each indexer call (by index span).
    index_keys: HashMap<(usize, usize), Type>,
    /// Names of a `match` that read borrowed data (`match (x)`), for the help to write `match (mut x)`.
    match_reads: HashSet<usize>,
    /// Names of a `match (mut x)` that hold a copy (a number, `bool`).
    match_copies: HashSet<usize>,
    index_derefs: HashMap<(usize, usize), Vec<bool>>,
    /// The element type of `x[key]` with an indexer, by the span of the key.
    index_out: HashMap<(usize, usize), Type>,
    /// Set while a place is looked up to be changed (automatic dereference then needs `DerefMut`).
    deref_write: bool,
    iter_calls: HashSet<(usize, usize)>,
    slice_methods: HashMap<(usize, usize), String>,
    /// The targets of impls for every slice as written (`T[]` of `impl<T> X for T[]`).
    recv_params: HashMap<(usize, usize), String>,
    slice_owners: HashSet<String>,
    rt_sizes: HashMap<String, u64>,
    rt_enums: Vec<String>,
    enum_statics: HashMap<(usize, usize), (String, String, bool)>,
    trait_calls: HashSet<(usize, usize)>,
    trait_statics: HashMap<(usize, usize), String>,
    builtin_statics: HashMap<(usize, usize), String>,
    variant_hints: HashMap<(usize, usize), String>,
    variant_defaults: HashMap<(usize, usize), String>,
    /// The bound that `param_method` looks at next (see `pick_bound`).
    bound_choice: Option<String>,
    struct_targs: HashMap<(usize, usize), Vec<ConstArg>>,
    moves: HashSet<(usize, usize)>,
    /// The argument being checked goes to a read-only parameter (a `String` may be lent as `string`).
    str_arg: bool,
    /// How many lambdas enclose the code being checked.
    lambda_depth: usize,
    /// Checking the conditions of a contract (`req`, `ens`).
    in_contract: bool,
    /// The type expected from the call being checked (to find type arguments).
    call_expected: Option<Ty>,
    generic_enums: HashMap<String, GenericEnum>,
    /// Enums made from generic enums, by template and arguments.
    enum_instances: HashMap<(usize, Vec<crate::types::GArg>), usize>,
    /// Instances made before the variants of the templates were known.
    pending_enum_instances: Vec<usize>,
    variants_ready: bool,
    default_methods: Vec<(String, String)>,
    /// Modules and `pub` (which fields and methods other files may use).
    vis: Visibility,
}

/// The variable of a `foreach` loop, declared anew in every round.
#[derive(Clone, Copy)]
enum EachVar<'a> {
    /// `foreach (x in a)` / `foreach (mut x in a)`
    Items {
        mutable: bool,
        var: &'a Spanned<String>,
        iter: &'a Spanned<Expr>,
    },
    /// `foreach (i in 1..10)` – `i` has type `ty`.
    Range { var: &'a Spanned<String>, ty: Ty },
    /// `foreach (a in args)` over a pack: unrolled, one round for each value.
    Pack {
        mutable: bool,
        var: &'a Spanned<String>,
        iter: &'a Spanned<Expr>,
    },
}

/// Checks the program. When an `Atomic` is used like a plain value, the
/// program is rewritten to its method calls and checked again: the program to
/// run comes back too.
pub fn check(program: Program) -> Result<(Program, Info), Vec<Diag>> {
    const_lens::start();
    let mut program = program;
    let open = program.open_uses.clone();
    let methods = if open.wait() { unused_use::trait_methods(&program) } else { HashMap::default() };
    add_main_exit(&mut program);
    add_test_exits(&mut program);
    let found = contracts::check(&program);
    if found.is_ok() {
        contracts::add_checks(&mut program);
    }
    let (program, mut info) = match (check_program(program, None), found) {
        (Ok((p, mut info)), Ok((warnings, contracts))) => {
            // (The conditions of `req` were checked once more, as the checks at run time.)
            let more: Vec<Diag> = warnings.into_iter().filter(|w| !info.warnings.iter().any(|i| i.span == w.span && i.msg == w.msg)).collect();
            info.warnings.extend(more);
            info.contracts = contracts;
            info.warnings.extend(unused_use::report(&open, &info.picked, &methods));
            (p, info)
        }
        (Ok(_), Err(errors)) => return Err(errors),
        (Err(errors), Ok(_)) => return Err(errors),
        (Err(mut errors), Err(more)) => {
            errors.extend(more);
            errors.sort_by_key(|d| d.span.start);
            return Err(errors);
        }
    };
    // `const { }` blocks run now, for every call (with its `const` arguments).
    if !info.const_calls.is_empty() || program.funcs.iter().any(|f| f.body.iter().any(|(s, _)| matches!(s, Stmt::ConstBlock(_)))) {
        let split = crate::capture_parts::split(program.clone(), &mut info);
        let errs = crate::interp::const_checks(&split, &info);
        if !errs.is_empty() {
            return Err(errs);
        }
    }
    Ok((program, info))
}

/// `T::ORIGIN`, `Buffer<u8>::EMPTY`: a constant whose value a function gives (see assoc_consts.rs).
fn is_const_call(e: &Expr) -> bool {
    let name = match e {
        Expr::Call(callee, _) => match &callee.0 {
            Expr::Path { name, .. } | Expr::GenericFn { name, .. } => &name.0,
            _ => return false,
        },
        Expr::MethodCall { method, path: true, .. } => &method.0,
        Expr::Variant { variant, .. } => &variant.0,
        _ => return false,
    };
    crate::assoc_consts::is_const_name(name)
}

/// `source`: the program as it was written, when `program` is another one made of it.
fn check_program(mut program: Program, source: Option<&Program>) -> Result<(Program, Info), Vec<Diag>> {
    let mut info = check_hinted(&program, source.unwrap_or(&program), true)?;
    const_lens::write_lengths(&mut program, &info.lengths);
    if info.op_uses.is_empty() && info.coercions.is_empty() {
        return Ok((program, info));
    }
    let warnings = info.warnings.clone();
    let picked = std::mem::take(&mut info.picked);
    let mut lowered = op_traits::lower(program, &info.op_uses, &info.coercions, &info.kept_consts);
    let mut info = check_hinted(&lowered, &lowered, false)?;
    // A coercion found only now (inside code that `lower` wrote) is put in too.
    for _ in 0..4 {
        if info.coercions.is_empty() {
            break;
        }
        lowered = op_traits::lower(lowered, &HashMap::default(), &info.coercions, &Default::default());
        info = check_hinted(&lowered, &lowered, false)?;
    }
    // As the program was written, not as it was lowered.
    info.warnings = warnings;
    info.picked = picked;
    Ok((lowered, info))
}

/// The function that starts a program whose `main` gives something else than `void` or
/// `i32`: `i32 fn main#exit() { return main().report(); }`. No program can use this name.
pub const MAIN_EXIT: &str = "main#exit";
const TERMINATION: &str = "std::core::Termination";

/// Adds `MAIN_EXIT` when `main` needs it: like in Rust, the trait `Termination` of its
/// result makes the exit code.
fn add_main_exit(program: &mut Program) {
    if crate::modules::NO_MAIN.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let Some(main) = program.funcs.iter().find(|f| f.name.0 == "main") else { return };
    let plain = |n: &str| is_plain(main, n);
    if plain("void") || plain("i32") || !main.generics.is_empty() || !main.params.is_empty() || main.is_unsafe {
        return;
    }
    let exit = exit_fn(main, MAIN_EXIT.to_string());
    program.funcs.push(exit);
}

fn is_plain(f: &Func, ret: &str) -> bool {
    matches!(&f.ret.0, TypeExpr::Named { name, mark: Mode::Read, legacy: None } if name == ret)
}

/// The function `flint test` calls for the test `name`: `i32 fn name#test()`, 0 = passed.
pub fn test_exit(name: &str) -> String {
    format!("{name}{TEST_EXIT}")
}
const TEST_EXIT: &str = "#test";

/// Adds `test_exit` of every `#[test]` function (there are some only for `flint test`
/// and `flint check`).
fn add_test_exits(program: &mut Program) {
    let exits: Vec<Func> = program.funcs.iter().filter(|f| f.test.is_some()).map(|f| exit_fn(f, test_exit(&f.name.0))).collect();
    program.funcs.extend(exits);
}

/// `i32 fn name() { return main().report(); }`; for a `void` function `main(); return 0;`.
fn exit_fn(main: &Func, name: String) -> Func {
    // Every part has a place of its own inside the name `main`: the tables of the checker go by places.
    // (a name of one letter has at least `(){` after it, where no expression can begin)
    let at = |a: usize, b: usize| main.name.1.start + a..main.name.1.start + b;
    let mut value = (Expr::Call(Box::new((Expr::Var(main.name.0.clone()), at(0, 1))), Vec::new()), at(0, 2));
    if matches!(&main.ret.0, TypeExpr::Named { mark: Mode::Own, .. } | TypeExpr::Generic { mark: Mode::Own, .. } | TypeExpr::Tuple { mark: Mode::Own, .. } | TypeExpr::Array { mark: Mode::Own, .. }) {
        value = (Expr::Own(Box::new(value)), at(0, 3));
    }
    let report = Expr::MethodCall { recv: Box::new(value.clone()), method: ("report".to_string(), at(1, 2)), args: Vec::new(), targs: Vec::new(), path: false, of: None };
    let mut exit = main.clone();
    exit.test = None;
    exit.track_caller = false;
    exit.name = (name, at(2, 3));
    exit.ret = (TypeExpr::Named { name: "i32".to_string(), mark: Mode::Read, legacy: None }, at(2, 4));
    exit.is_const = false;
    exit.contracts = Default::default();
    exit.trusted = None;
    exit.checks = Vec::new();
    exit.body = if is_plain(main, "void") {
        vec![(Stmt::Expr(value), at(0, 3)), (Stmt::Return(Some((Expr::Int("0".to_string()), at(1, 3)))), at(1, 4))]
    } else {
        vec![(Stmt::Return(Some((report, at(1, 3)))), at(1, 4))]
    };
    exit
}

/// The types of variables declared from a bare integer literal (`mut i := 0;`),
/// by the span of the variable's name.
type LitHints = HashMap<(usize, usize), Type>;

/// Checks the program; like Rust, a variable declared from a bare integer
/// literal gets its type from how it is used (`i < list.len()` makes it
/// `usize`). A use that needs another integer type is noted, and the program
/// is checked again with that type for the variable.
fn check_hinted(program: &Program, source: &Program, sugar: bool) -> Result<Info, Vec<Diag>> {
    let mut hints = LitHints::default();
    for _ in 0..16 {
        let mut found = Vec::new();
        let r = check_with(program, source, sugar, &hints, &mut found);
        let mut new = false;
        for (k, t) in found {
            if let std::collections::hash_map::Entry::Vacant(e) = hints.entry(k) {
                e.insert(t);
                new = true;
            }
        }
        if !new || r.is_ok() {
            return r;
        }
    }
    check_with(program, source, sugar, &hints, &mut Vec::new())
}

fn check_with(program: &Program, source: &Program, sugar: bool, hints: &LitHints, found: &mut Vec<((usize, usize), Type)>) -> Result<Info, Vec<Diag>> {
    let mut c = Checker {
        source,
        lengths: HashMap::default(),
        fields_of: None,
        in_part: const_lens::in_part(),
        local_const_decls: HashMap::default(),
        lit_hints: hints.clone(),
        lit_found: Vec::new(),
        lit_target: None,
        aliases: HashMap::default(),
        alias_decls: HashMap::default(),
        resolving: Vec::new(),
        struct_ids: HashMap::default(),
        structs: HashMap::default(),
        enum_ids: HashMap::default(),
        enums: HashMap::default(),
        methods: HashMap::default(),
        sigs: HashMap::default(),
        c_fns: program_c_fns(program),
        unsafe_fns: program_unsafe_fns(program),
        in_callee: false,
        c_variadic: program.funcs.iter().filter(|f| f.c_abi && f.variadic).map(|f| f.name.0.clone()).collect(),
        variadic_call: false,
        free_args: HashMap::default(),
        unheld_args: HashMap::default(),
        c_structs: program.structs.iter().filter(|s| s.c_layout).map(|s| s.name.0.clone()).collect(),
        raw_place: false,
        raw_deref: None,
        fn_types: HashMap::default(),
        outer_captures: Vec::new(),
        captured: HashMap::default(),
        closure_lends: None,
        callee_carried: None,
        closures: HashMap::default(),
        capture_from: HashMap::default(),
        capture_uses: HashMap::default(),
        field_calls: HashSet::default(),
        outer_env: None,
        given_env: None,
        targs_used: HashSet::default(),
        scopes: Vec::new(),
        vars: Vec::new(),
        states: Vec::new(),
        loans: Vec::new(),
        next_loan: 0,
        live: HashMap::default(),
        ret_ty: Ty::value(Type::Void),
        ret_source: 0,
        ret_named: None,
        ret_trait: None,
        trait_rets: HashMap::default(),
        this_names: Vec::new(),
        lifetimes: program.lifetimes.clone(),
        lt_decls: Default::default(),
        lt_slots: Vec::new(),
        lt_names: Vec::new(),
        ret_use: None,
        self_lts: Vec::new(),
        scope_lts: Vec::new(),
        ties: HashMap::default(),
        call_key: None,
        field_contents: HashSet::default(),
        lt_reported: HashSet::default(),
        two_phase: false,
        lenders: Vec::new(),
        call_carried: HashMap::default(),
        lent_carried: HashMap::default(),
        deref_recv: HashSet::default(),
        call_recv: HashMap::default(),
        errors: Vec::new(),
        lit_types: Default::default(),
        borrows: Default::default(),
        slice_refs: HashSet::default(),
        const_copies: HashSet::default(),
        warnings: Vec::new(),
        picked: program.open_uses.wait().then(Picked::default),
        temp_slice: None,
        this_amp: false,
        kept_borrows: HashSet::default(),
        borrow_fields: HashSet::default(),
        borrow_types: HashSet::default(),
        own_recv_kept: HashMap::default(),
        own_recv_alone: HashSet::default(),
        write_through: HashSet::default(),
        mut_arg: false,
        marker_optional: None,
        lent_matches: HashSet::default(),
        match_types: HashMap::default(),
        yields: Vec::new(),
        match_strict: None,
        match_ret: None,
        match_left: None,
        loop_head: false,
        chain_recv: false,
        own_lit_site: None,
        own_lit_ty: None,
        part_hint: HashMap::default(),
        used_part: None,
        assign_target: false,
        union_quiet: false,
        origins: Vec::new(),
        builtins: HashSet::default(),
        loops: Vec::new(),
        dollar: 0,
        borrow_copy_at: None,
        global_decls: program.globals.iter().map(|g| (g.name.0.clone(), g.clone())).collect(),
        globals: Vec::new(),
        global_ids: HashMap::default(),
        const_ints: HashMap::default(),
        const_stack: Vec::new(),
        effects: HashMap::default(),
        expr_types: ExprTypes::default(),
        method_keys: HashMap::default(),
        mut_methods: HashSet::default(),
        call_effects: None,
        const_ctx: None,
        global_value: false,
        const_fns: HashSet::default(),
        local_const_ints: HashMap::default(),
        counts: HashMap::default(),
        unsafe_depth: 0,
        asks_sizes: program.asks_sizes,
        asks_traits: program.asks_traits.clone(),
        arg_traits: HashMap::default(),
        call_traits: HashMap::default(),
        asm_out: false,
        asm_out_ty: None,
        ptr_slices: HashSet::default(),
        ptr_sizes: HashMap::default(),
        ptr_retypes: HashMap::default(),
        ptr_elems: HashMap::default(),
        type_names: HashMap::default(),
        generic_scope: Vec::new(),
        method_generics: HashMap::default(),
        method_outer: HashMap::default(),
        outer_pending: Vec::new(),
        hint_params: HashSet::default(),
        generic_fns: HashMap::default(),
        fn_packs: HashMap::default(),
        pack_vars: HashSet::default(),
        const_param_vars: HashSet::default(),
        const_pack_items: HashSet::default(),
        cur_fn: String::new(),
        const_calls: Vec::new(),
        const_params: HashMap::default(),
        format_fns: HashMap::default(),
        const_block_vars: None,
        generic_structs: HashMap::default(),
        struct_names: HashMap::default(),
        instances: HashMap::default(),
        pending_instances: Vec::new(),
        fields_ready: false,
        too_deep: false,
        traits: HashMap::default(),
        trait_impls: HashMap::default(),
        impl_infos: Vec::new(),
        bound_args: HashMap::default(),
        projections: HashMap::default(),
        proj_ids: HashMap::default(),
        bound_assoc: HashMap::default(),
        impl_assoc: Vec::new(),
        impl_trait_args: Vec::new(),
        impl_args_at: HashMap::default(),
        chosen_trait: program.consts.chosen.clone(),
            impl_extras: Vec::new(),
        method_impl: HashMap::default(),
        tuple_impls: Vec::new(),
        tuple_owners: Vec::new(),
        blanket_methods: HashMap::default(),
        generic_args: HashMap::default(),
        global_args: HashMap::default(),
        pack_types: HashMap::default(),
            call_types: HashMap::default(),
            bound_types: HashSet::default(),
            variant_types: HashMap::default(),
        const_uses: HashMap::default(),
        param_counts: HashMap::default(),
        method_consts: HashMap::default(),
        value_results: HashSet::default(),
        ref_rets: HashSet::default(),
        static_args: HashMap::default(),
        amp_uses: HashSet::default(),
        content_results: HashSet::default(),
        view_cache: HashMap::default(),
        deref_cache: HashMap::default(),
        deref_peeked: None,
        ref_want: None,
        want_ptr: false,
        ret_mut: false,
        mut_wants_ref: false,
        deref_views: HashSet::default(),
        derefs: HashMap::default(),
        op_uses: Default::default(),
        same_names: program.same_names.clone(),
        const_rets: program.consts.rets.clone(),
        static_params: generics::static_params(program),
        impl_traits: program.impls.iter().map(|i| i.trait_name.as_ref().map(|t| t.0.clone())).collect(),
        kept_consts: Default::default(),
        local_consts: HashMap::default(),
        lasting_consts: HashSet::default(),
        coercions: HashMap::default(),
        op_sugar: sugar,
        one_access: Vec::new(),
        op_recvs: HashSet::default(),
        peek_quiet: false,
        incdec_stmt: None,
        index_calls: HashMap::default(),
        index_keys: HashMap::default(),
        match_reads: HashSet::default(),
        match_copies: HashSet::default(),
        index_derefs: HashMap::default(),
        index_out: HashMap::default(),
        deref_write: false,
        iter_calls: HashSet::default(),
        slice_methods: HashMap::default(),
        slice_owners: HashSet::default(),
        recv_params: HashMap::default(),
        rt_enums: Vec::new(),
        rt_sizes: HashMap::default(),
        enum_statics: HashMap::default(),
        trait_calls: HashSet::default(),
        trait_statics: HashMap::default(),
        builtin_statics: HashMap::default(),
        variant_hints: HashMap::default(),
        variant_defaults: HashMap::default(),
        bound_choice: None,
        struct_targs: HashMap::default(),
        moves: HashSet::default(),
        str_arg: false,
        lambda_depth: 0,
        in_contract: false,
        call_expected: None,
        generic_enums: HashMap::default(),
        enum_instances: HashMap::default(),
        pending_enum_instances: Vec::new(),
        variants_ready: false,
        default_methods: Vec::new(),
        vis: program.vis.clone(),
    };
    c.declare_traits(program);
    c.declare_structs(program);
    c.declare_enums(program);
    c.collect_aliases(program);
    c.collect_impl_headers(program);
    c.collect_struct_fields(program);
    c.fields_of = None;
    c.check_unions(program);
    c.check_c_structs(program);
    c.collect_variants(program);
    c.fields_of = None;
    c.check_type_cycles(program);
    c.check_alignments(program);
    c.collect_trait_methods(program);
    c.collect_lt_decls(program);
    c.collect_trait_lts(program);
    c.collect_lending(program);
    c.collect_signatures(program);
    c.collect_methods(program);
    c.check_trait_impls(program);
    c.declare_globals(program);
    c.collect_effects(program);
    c.collect_lifetimes(program);
    c.collect_trait_rets(program);
    let global_order = c.check_globals(program);
    for f in &program.funcs {
        let of = if f.name.0 == MAIN_EXIT { Some("main") } else { f.name.0.strip_suffix(TEST_EXIT) };
        if of.is_none_or(|of| c.check_main_result(program, of)) {
            c.check_func(f);
        }
    }
    c.check_exports(program);
    for (text, span) in &program.global_asm {
        let t = text.replace("{{", "").replace("}}", "");
        if t.contains('{') || t.contains('}') {
            c.err(span, "`asm` outside a function has no operands, so `{` and `}` cannot stand alone").help("write `{{` and `}}` for the characters");
        }
    }
    for (i, imp) in program.impls.iter().enumerate() {
        c.check_impl(imp, i);
    }
    c.check_trait_defaults(program);

    if c.errors.is_empty() {
        let enums = c
            .enums
            .iter()
            .filter(|(id, _)| crate::types::enum_instance_of(**id).is_none_or(|i| i.0 == **id))
            .map(|(_, e)| {
                let rt = EnumRt {
                    name: e.name.clone(),
                    variants: e
                        .variants
                        .iter()
                        .map(|v| VariantRt {
                            name: v.name.clone(),
                            value: v.value,
                            fields: match &v.kind {
                                VKind::Named(fs) => Some(fs.iter().map(|f| f.0.clone()).collect()),
                                _ => None,
                            },
                            tuple: matches!(v.kind, VKind::Tuple(_)),
                        })
                        .collect(),
                    repr: e.repr,
                    default: e.default,
                };
                (e.name.clone(), rt)
            })
            .collect();
        let unions = program
            .structs
            .iter()
            .filter(|s| s.union)
            .filter_map(|s| {
                let fields = crate::types::struct_fields(*c.struct_ids.get(&s.name.0)?);
                let number = |t: Type| (t.is_int() || t.is_float() || t == Type::Char || t == Type::Bool).then_some(t);
                Some((s.name.0.clone(), fields.into_iter().map(|t| (c.shape_of(t), number(t))).collect()))
            })
            .collect();
        return Ok(Info {
            const_calls: c.const_calls,
            no_values: HashMap::default(),
            values: HashMap::default(),
            generic_args: c.generic_args,
            global_args: c.global_args,
            pack_types: c.pack_types,
            arg_traits: c.arg_traits,
            call_traits: c.call_traits,
            call_types: c.call_types,
            bound_types: c.bound_types,
            variant_types: c.variant_types,
            const_uses: c.const_uses,
            param_counts: c.param_counts,
            method_consts: c.method_consts,
            value_results: c.value_results,
            ref_rets: c.ref_rets,
            amp_uses: c.amp_uses,
            default_methods: c.default_methods.clone(),
            variant_params: variant_params(program),
            iter_calls: c.iter_calls,
            slice_methods: c.slice_methods,
            slice_owners: c.slice_owners,
            tuple_owners: c.tuple_owners.iter().map(|(o, t, ps)| (o.clone(), crate::types::Shape::of(*t, ps))).collect(),
            recv_params: c.recv_params,
            // (with the default bodies the blanket impls did not write)
            blanket_methods: c
                .default_methods
                .iter()
                .filter_map(|(m, _)| crate::ast::split_method(m))
                .filter(|(o, _)| program.impls.iter().any(|i| i.target.0 == *o && i.generics.iter().any(|g| g.name.0 == *o)))
                .map(|(o, m)| (m.to_string(), o.to_string()))
                .chain(c.blanket_methods.into_iter().map(|(k, (_, o))| (k, o)))
                .collect(),
            type_params: c.generic_structs.iter().map(|(n, g)| (n.clone(), g.params.iter().map(|p| p.0.clone()).collect())).chain(c.generic_enums.iter().map(|(n, g)| (n.clone(), g.params.iter().map(|p| p.0.clone()).collect()))).collect(),
            rt_enums: c.rt_enums,
            rt_sizes: c.rt_sizes,
            enum_statics: c.enum_statics,
            trait_calls: c.trait_calls,
            trait_statics: c.trait_statics,
            builtin_statics: c.builtin_statics,
            variant_hints: c.variant_hints,
            variant_defaults: c.variant_defaults,
            default_trait_methods: c.traits.iter().filter(|(n, _)| crate::types::plain_trait(n).is_some()).flat_map(|(_, t)| t.methods.iter().map(|m| m.0.clone())).collect(),
            struct_targs: c.struct_targs,
            moves: c.moves,
            types: c.expr_types,
            contracts: None,
            proven_calls: HashMap::default(),
            proven_indexes: HashSet::default(),
            closures: c.closures.into_iter().map(|(k, t)| (k, ClosureInfo::new(t, k, &c.capture_from))).collect(),
            capture_uses: c.capture_uses,
            field_calls: c.field_calls,
            global_order,
            counts: c.counts,
            lengths: c.lengths,
            ptr_slices: c.ptr_slices,
            ptr_sizes: c.ptr_sizes,
            ptr_retypes: c.ptr_retypes,
            ptr_elems: c.ptr_elems,
            type_names: c.type_names,
            unions,
            enums,
            lits: c.lit_types.into_map(),
            derefs: c.derefs,
            op_uses: c.op_uses.into_map(),
            kept_consts: c.kept_consts,
            coercions: c.coercions,
            index_calls: c.index_calls,
            index_derefs: c.index_derefs,
            borrows: c.borrows.into_map().into_keys().collect(),
            slice_refs: c.slice_refs,
            const_copies: c.const_copies,
            warnings: c.warnings,
            picked: c.picked.unwrap_or_default(),
            kept_borrows: c.kept_borrows,
            lent_matches: c.lent_matches,
            match_types: c.match_types,
            borrow_fields: c.borrow_fields,
            borrow_types: c.borrow_types,
            write_through: c.write_through,
            builtins: c.builtins,
        });
    }
    found.append(&mut c.lit_found);
    // Loops are checked twice, which can produce the same error twice.
    let mut seen = HashSet::default();
    let mut errors: Vec<Diag> = c
        .errors
        .into_iter()
        .filter(|d| seen.insert((d.span.start, d.span.end, d.msg.clone())))
        .collect();
    errors.sort_by_key(|d| d.span.start);
    Err(errors)
}

// ----- liveness ------------------------------------------------------------
//
// A borrow stays active only while the variable holding it can still be used.
// This backward pass computes, for every statement, which variables may be
// used at that statement or later.

fn expr_uses(e: &Expr, live: &mut Live) {
    match e {
        Expr::Spread(n) => {
            live.insert(n.clone());
        }
        Expr::Var(n) => {
            live.insert(n.clone());
        }
        Expr::Own(inner) | Expr::MutOf(inner) | Expr::Try(inner) => expr_uses(&inner.0, live),
        Expr::Tuple(items) => {
            for i in items {
                expr_uses(&i.0, live);
            }
        }
        Expr::MutRef(place) | Expr::IncDec { place, .. } => place_uses(place, live),
        Expr::Array(items) => {
            for i in items {
                expr_uses(&i.0, live);
            }
        }
        Expr::ArrayRepeat { value, .. } => expr_uses(&value.0, live),
        Expr::Index { base, index } => {
            expr_uses(&base.0, live);
            expr_uses(&index.0, live);
        }
        Expr::Slice { base, lo, hi, .. } => {
            expr_uses(&base.0, live);
            expr_uses(&lo.0, live);
            expr_uses(&hi.0, live);
        }
        Expr::Dollar | Expr::Undefined | Expr::HasTrait(_) => {}
        Expr::Legacy { inner, .. } => expr_uses(&inner.0, live),
        Expr::Unary(_, inner) | Expr::Cast { inner, .. } => expr_uses(&inner.0, live),
        Expr::AddrOf { inner, .. } | Expr::Deref(inner) | Expr::PtrCast { inner, .. } => expr_uses(&inner.0, live),
        Expr::DerefIncDec { target, .. } => expr_uses(&target.0, live),
        Expr::Binary(l, _, r) => {
            expr_uses(&l.0, live);
            expr_uses(&r.0, live);
        }
        Expr::Ternary(c, a, b) => {
            expr_uses(&c.0, live);
            expr_uses(&a.0, live);
            expr_uses(&b.0, live);
        }
        Expr::Match { .. } => live_expr(e, live, &mut LiveMap::default(), None),
        Expr::Call(callee, args) => {
            expr_uses(&callee.0, live);
            for a in args {
                expr_uses(&a.0, live);
            }
        }
        Expr::StructLit { fields, .. } | Expr::Variant { args: VariantArgs::Named(fields), .. } => {
            for (_, v) in fields {
                expr_uses(&v.0, live);
            }
        }
        Expr::Variant { args: VariantArgs::Tuple(items, _), .. } => {
            for i in items {
                expr_uses(&i.0, live);
            }
        }
        Expr::Variant { args: VariantArgs::None, .. } => {}
        Expr::Field { base, .. } => expr_uses(&base.0, live),
        Expr::MethodCall { recv, args, .. } => {
            expr_uses(&recv.0, live);
            for a in args {
                expr_uses(&a.0, live);
            }
        }
        Expr::Lambda(f) => live.extend(closures::free_vars(f).into_iter().map(|n| n.0)),
        Expr::Path { .. } | Expr::GenericFn { .. } => {}
        Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Char(_) | Expr::Str(_) | Expr::Bytes(_) => {}
    }
}

/// A place uses its variable and the variables in its indexes.
fn place_uses(place: &Place, live: &mut Live) {
    live.insert(place.root.0.clone());
    for seg in &place.path {
        if let Seg::Index(i, _) = seg {
            expr_uses(&i.0, live);
        }
    }
}

/// What is live where `break` and `continue` of the innermost loop jump to.
struct Jumps {
    brk: Live,
    cont: Live,
}

type LiveMap = HashMap<(usize, usize), Live>;

fn live_block(block: &[Spanned<Stmt>], out: Live, map: &mut LiveMap, jumps: Option<&Jumps>) -> Live {
    let mut live = out;
    for (stmt, span) in block.iter().rev() {
        live = live_stmt(stmt, live, map, jumps);
        map.insert((span.start, span.end), live.clone());
    }
    live
}

fn live_stmt(stmt: &Stmt, out: Live, map: &mut LiveMap, jumps: Option<&Jumps>) -> Live {
    match stmt {
        Stmt::Let { name, value, .. } | Stmt::Const { name, value, .. } => {
            let mut live = out;
            live.remove(&name.0);
            live_expr(&value.0, &mut live, map, jumps);
            live
        }
        Stmt::LetTuple { names, value } => {
            let mut live = out;
            for (_, n) in names {
                live.remove(&n.0);
            }
            live_expr(&value.0, &mut live, map, jumps);
            live
        }
        Stmt::Match { value, arms } => {
            let mut live = Live::default();
            for arm in arms {
                let mut l = live_block(&arm.body, out.clone(), map, jumps);
                for n in arm.pats.iter().flat_map(|p| p.bindings.names()) {
                    l.remove(&n.0);
                }
                live.extend(l);
            }
            if arms.is_empty() {
                live.extend(out);
            }
            live_expr(&value.0, &mut live, map, jumps);
            live
        }
        Stmt::Asm { operands, .. } => {
            let mut live = out;
            for o in operands.iter().filter(|o| matches!(o.dir, AsmDir::Out | AsmDir::LateOut)) {
                let p = o.place.as_ref().unwrap();
                if p.is_plain_var() {
                    live.remove(&p.root.0);
                }
            }
            for o in operands {
                match (&o.dir, &o.place) {
                    (AsmDir::Out | AsmDir::LateOut, Some(p)) => {
                        if !p.is_plain_var() {
                            live_place(p, &mut live, map, jumps);
                        }
                    }
                    _ => live_expr(&o.value.0, &mut live, map, jumps),
                }
            }
            live
        }
        Stmt::Assign { target, value } => {
            let mut live = out;
            if target.is_plain_var() {
                live.remove(&target.root.0);
            } else {
                live_place(target, &mut live, map, jumps);
            }
            live_expr(&value.0, &mut live, map, jumps);
            live
        }
        Stmt::Foreach { var, iter, body, .. } => {
            // Like `while`: the array is borrowed again in every round.
            let mut head = out.clone();
            foreach_uses(iter, &mut head, map, jumps);
            loop {
                let j = Jumps {
                    brk: out.clone(),
                    cont: head.clone(),
                };
                let mut body_in = live_block(body, head.clone(), map, Some(&j));
                body_in.remove(&var.0);
                let mut next = out.clone();
                foreach_uses(iter, &mut next, map, jumps);
                next.extend(body_in);
                if next == head {
                    return head;
                }
                head = next;
            }
        }
        Stmt::Uninit { .. } => out,
        Stmt::If {
            cond,
            then_block,
            else_block,
        } => {
            let mut live = live_block(then_block, out.clone(), map, jumps);
            match else_block {
                Some(b) => live.extend(live_block(b, out, map, jumps)),
                None => live.extend(out),
            }
            live_expr(&cond.0, &mut live, map, jumps);
            live
        }
        Stmt::While { cond, body } => {
            // The condition is checked at the head; from there the loop either
            // ends (`out`) or runs the body.
            let mut head = out.clone();
            live_expr(&cond.0, &mut head, map, jumps);
            loop {
                let j = Jumps {
                    brk: out.clone(),
                    cont: head.clone(),
                };
                let body_in = live_block(body, head.clone(), map, Some(&j));
                let mut next = out.clone();
                live_expr(&cond.0, &mut next, map, jumps);
                next.extend(body_in);
                if next == head {
                    return head;
                }
                head = next;
            }
        }
        Stmt::DoWhile { body, cond } => {
            let mut body_in = Live::default();
            loop {
                let mut at_cond = out.clone();
                at_cond.extend(body_in.clone());
                live_expr(&cond.0, &mut at_cond, map, jumps);
                let j = Jumps {
                    brk: out.clone(),
                    cont: at_cond.clone(),
                };
                let next = live_block(body, at_cond, map, Some(&j));
                if next == body_in {
                    return body_in;
                }
                body_in = next;
            }
        }
        Stmt::For {
            init,
            cond,
            step,
            body,
        } => {
            let mut head = out.clone();
            if let Some(c) = cond {
                live_expr(&c.0, &mut head, map, jumps);
            }
            loop {
                let step_in = live_block(step, head.clone(), map, None);
                let j = Jumps {
                    brk: out.clone(),
                    cont: step_in.clone(),
                };
                let body_in = live_block(body, step_in, map, Some(&j));
                let mut next = out.clone();
                if let Some(c) = cond {
                    live_expr(&c.0, &mut next, map, jumps);
                }
                next.extend(body_in);
                if next == head {
                    break;
                }
                head = next;
            }
            live_block(init, head, map, None)
        }
        Stmt::Func(_) => out,
        Stmt::Break => jumps.map(|j| j.brk.clone()).unwrap_or_default(),
        Stmt::Continue => jumps.map(|j| j.cont.clone()).unwrap_or_default(),
        Stmt::Return(value) => {
            let mut live = Live::default();
            if let Some(v) = value {
                live_expr(&v.0, &mut live, map, jumps);
            }
            live
        }
        Stmt::Expr(e) | Stmt::Value(e) => {
            let mut live = out;
            live_expr(&e.0, &mut live, map, jumps);
            live
        }
        Stmt::DerefAssign { target, value } => {
            let mut live = out;
            live_expr(&target.0, &mut live, map, jumps);
            live_expr(&value.0, &mut live, map, jumps);
            live
        }
        Stmt::Unsafe(body) | Stmt::Block(body) | Stmt::ConstBlock(body) => live_block(body, out, map, jumps),
    }
}

fn foreach_uses(iter: &ForeachIter, live: &mut Live, map: &mut LiveMap, jumps: Option<&Jumps>) {
    match iter {
        ForeachIter::Items(e) => live_expr(&e.0, live, map, jumps),
        ForeachIter::Range { lo, hi, .. } => {
            live_expr(&lo.0, live, map, jumps);
            live_expr(&hi.0, live, map, jumps);
        }
    }
}

/// Whether `e` has a `match` with a value in it (not counting lambdas).
fn has_match(e: &Expr) -> bool {
    matches!(e, Expr::Match { .. }) || crate::prove::children(e).iter().any(|c| has_match(&c.0))
}

/// Adds what `e` uses to what is live after it, and notes what is live at the statements
/// in the arms of a `match` with a value: what the rest of the expression around uses is
/// live there too (before the `match` it may already be on its way into a call).
fn live_expr(e: &Expr, live: &mut Live, map: &mut LiveMap, jumps: Option<&Jumps>) {
    if !has_match(e) {
        return expr_uses(e, live);
    }
    if let Expr::Match { value, arms } = e {
        let mut before = Live::default();
        for arm in arms {
            let mut l = live_block(&arm.body, live.clone(), map, jumps);
            for n in arm.pats.iter().flat_map(|p| p.bindings.names()) {
                l.remove(&n.0);
            }
            before.extend(l);
        }
        *live = before;
        return live_expr(&value.0, live, map, jumps);
    }
    let children = crate::prove::children(e);
    let after = live.clone();
    expr_uses(e, live);
    let many = children.iter().filter(|c| has_match(&c.0)).count() > 1;
    for (i, c) in children.iter().enumerate().filter(|(_, c)| has_match(&c.0)) {
        let mut around = after.clone();
        for (_, o) in children.iter().enumerate().filter(|(j, _)| *j != i) {
            expr_uses(&o.0, &mut around);
        }
        if let (Expr::MutRef(p) | Expr::IncDec { place: p, .. }, _) = (e, i) {
            around.insert(p.root.0.clone());
        }
        if let (true, Some(j)) = (many, jumps) {
            around.extend(j.brk.iter().chain(&j.cont).cloned());
        }
        live_expr(&c.0, &mut around, map, jumps);
        live.extend(around);
    }
}

/// `live_expr` of a place that is written: its variable and its indexes.
fn live_place(place: &Place, live: &mut Live, map: &mut LiveMap, jumps: Option<&Jumps>) {
    live_expr(&Expr::MutRef(place.clone()), live, map, jumps);
}

// ----- helpers ---------------------------------------------------------------

fn merge(a: &VarState, b: &VarState) -> VarState {
    match (a, b) {
        (VarState::Ok, VarState::Ok) => VarState::Ok,
        (VarState::Dangling(n, s), _) | (_, VarState::Dangling(n, s)) => VarState::Dangling(n.clone(), s.clone()),
        (VarState::Moved(s), VarState::Moved(_)) => VarState::Moved(s.clone()),
        (VarState::Moved(s), _)
        | (VarState::MaybeMoved(s), _)
        | (_, VarState::Moved(s))
        | (_, VarState::MaybeMoved(s)) => VarState::MaybeMoved(s.clone()),
        (VarState::Partial(x), VarState::Partial(y)) => {
            let mut out: Vec<PartMove> = x
                .iter()
                .map(|m| match y.iter().find(|n| n.path == m.path) {
                    Some(n) => PartMove { maybe: m.maybe || n.maybe, ..m.clone() },
                    None => PartMove { maybe: true, ..m.clone() },
                })
                .collect();
            for n in y {
                if !x.iter().any(|m| m.path == n.path) {
                    out.push(PartMove { maybe: true, ..n.clone() });
                }
            }
            VarState::Partial(out)
        }
        (VarState::Partial(x), VarState::Ok) | (VarState::Ok, VarState::Partial(x)) => {
            VarState::Partial(x.iter().map(|m| PartMove { maybe: true, ..m.clone() }).collect())
        }
        (VarState::Unset(s), VarState::Unset(_)) => VarState::Unset(s.clone()),
        (VarState::Unset(s) | VarState::MaybeUnset(s), _) | (_, VarState::Unset(s) | VarState::MaybeUnset(s)) => {
            VarState::MaybeUnset(s.clone())
        }
    }
}

/// Whether the number `v` fits into the integer type `t`.
fn fits(v: i128, t: Type) -> bool {
    if t.is_signed_int() {
        let (min, max) = t.signed_bounds();
        v >= min && v <= max
    } else {
        v >= 0 && (v as u128) <= t.unsigned_max()
    }
}

/// A bare integer literal, maybe negative: `0`, `-1`.
fn is_int_literal(e: &Expr) -> bool {
    match e {
        Expr::Int(_) => true,
        Expr::Unary(UnOp::Neg, inner) => matches!(inner.0, Expr::Int(_)),
        _ => false,
    }
}

/// A `match` whose arms give only bare integer literals: the type comes from the use too.
fn gives_int_literals(e: &Expr) -> bool {
    let Expr::Match { arms, .. } = e else { return false };
    let mut values = arms.iter().filter_map(|a| if let Some((Stmt::Value(v), _)) = a.body.last() { Some(&v.0) } else { None }).peekable();
    values.peek().is_some() && values.all(|v| is_int_literal(v) || gives_int_literals(v))
}

/// `2..<4` with bare integer literals: its type (`Range<i32>`) comes from the use too.
fn is_range_literal(e: &Expr) -> bool {
    match e {
        Expr::StructLit { name, targs, fields } => {
            targs.is_empty() && name.0.starts_with("std::core::Range") && name.1.start == name.1.end && fields.iter().all(|f| is_int_literal(&f.1 .0))
        }
        _ => false,
    }
}

fn is_untyped_literal(e: &Expr) -> bool {
    match e {
        Expr::Int(_) | Expr::Float(_) | Expr::Dollar => true,
        Expr::Unary(UnOp::Neg, inner) => matches!(inner.0, Expr::Int(_) | Expr::Float(_)),
        _ => false,
    }
}

/// Structs and enums stored directly inside a value of type `t` (also inside tuples and arrays).
fn named_in(t: Type) -> Vec<Type> {
    match t {
        Type::Struct(_) | Type::Enum(_) => vec![t],
        Type::Tuple(id) => tuple_elems(id).into_iter().flat_map(named_in).collect(),
        Type::Result(id) => {
            let (ok, err) = result_types(id);
            let mut v = named_in(ok);
            v.extend(named_in(err));
            v
        }
        Type::Array(id) => named_in(array_info(id).0),
        _ => Vec::new(),
    }
}

/// Whether values of this type can be printed and turned into text.
fn printable(t: Type) -> bool {
    crate::types::printable(t)
}

/// Whether `==` / `!=` work on this type (arrays element by element; not slices).
fn comparable(t: Type) -> bool {
    crate::types::equatable(t)
}

/// The value of an index known while compiling (`2`, `$`, `$ - 1`); `last` is the value of `$`.
fn const_index(e: &Expr, last: i128) -> Option<i128> {
    match e {
        Expr::Dollar => Some(last),
        Expr::Binary(l, op, r) if matches!(op, BinOp::Add | BinOp::Sub) => {
            let (a, b) = (const_index(&l.0, last)?, const_index(&r.0, last)?);
            Some(if *op == BinOp::Add { a + b } else { a - b })
        }
        _ => const_int(e),
    }
}

/// A starting value for a type, for hints: `0`, `0.0`, `false`, `[0; 3]`.
fn sample_value(t: Type) -> String {
    match t {
        Type::Array(_) => {
            let mut dims = Vec::new();
            let mut e = t;
            while let Type::Array(id) = e {
                let (inner, len) = array_info(id);
                dims.push(len.to_string());
                e = inner;
            }
            format!("[{}; {}]", sample_value(e), dims.join(", "))
        }
        t if t.is_int() => "0".to_string(),
        t if t.is_float() => "0.0".to_string(),
        Type::Bool => "false".to_string(),
        Type::Str => "\"\"".to_string(),
        Type::Ptr(id) => if crate::types::ptr_info(id).1 { "&mut other" } else { "&other" }.to_string(),
        Type::Ref(id) => if crate::types::ref_info(id).1 { "&mut other" } else { "&other" }.to_string(),
        _ => "...".to_string(),
    }
}

/// A number, `bool`, a simple enum, a pointer: never kept borrowed in a variable.
fn is_simple(t: Ty) -> bool {
    t.is_copy() && !matches!(t.base, Type::Struct(_) | Type::Tuple(_) | Type::Array(_) | Type::Slice(_) | Type::Result(_))
}

/// Whether a value of type `t` may hold borrowed text (a `string`, also inside
/// a tuple, an array, `Option` or `Result`) or a borrow (`&i32`): it is copied, but what it borrows
/// must still be alive (like a Rust type with a lifetime).
/// See `ProgramInfo::variant_params`.
fn variant_params(program: &Program) -> HashMap<String, Vec<String>> {
    let mut all: HashMap<String, Vec<String>> = HashMap::default();
    for imp in program.impls.iter().filter(|i| !i.generics.is_empty() && !i.trait_args.is_empty()) {
        let names = all.entry(crate::ast::variant_name("", &imp.trait_args)).or_default();
        for g in &imp.generics {
            if !names.contains(&g.name.0) {
                names.push(g.name.0.clone());
            }
        }
    }
    all
}

/// The type behind the borrows `&T`, which `.field` and `[i]` open by themselves.
fn behind_refs(mut t: Type) -> Type {
    while let Some((to, _)) = t.amp() {
        t = to;
    }
    t
}

pub(crate) fn carries_borrow(t: Type) -> bool {
    carries_borrow_in(t, &mut Vec::new())
}

/// Like `carries_borrow`, but a type parameter alone borrows nothing: whether the
/// signature itself shows that a value of the type borrows.
pub(crate) fn shows_borrow(t: Type) -> bool {
    holds_in(t, &mut Vec::new(), &|t| match t {
        Type::Str | Type::Borrow(_) | Type::Ref(_) => true,
        Type::Closure(_) => carries_borrow(t),
        _ => false,
    })
}

/// Whether a value of `t` could keep something of `part` that is given to its
/// method. Text gives only reading, so nothing of it fits where there are
/// only borrows for changing (`struct Out { &'a mut String text; }`).
fn can_keep(t: Type, part: Type) -> bool {
    part != Type::Str
        || holds_in(t, &mut Vec::new(), &|t| match t {
            Type::Borrow(b) => {
                let (to, mutable) = crate::types::borrow_info(b);
                !mutable || carries_borrow(to)
            }
            Type::Ref(_) => t.amp().is_none_or(|(to, mutable)| !mutable || carries_borrow(to)),
            Type::Str => true,
            Type::Param(p) => crate::types::param_lends(p),
            Type::Closure(_) => carries_borrow(t),
            _ => false,
        })
}

/// A struct or enum with such a field (or data) borrows too, like a Rust
/// type with a lifetime parameter, but without writing it.
fn carries_borrow_in(t: Type, seen: &mut Vec<Type>) -> bool {
    holds_in(t, seen, &|t| match t {
        Type::Str | Type::Borrow(_) | Type::Ref(_) => true,
        Type::Param(p) => crate::types::param_lends(p),
        Type::Closure(id) => crate::types::closure(id).captures.iter().any(|c| c.mode != crate::types::Capture::Value || c.ty.is_ref()),
        _ => false,
    })
}

/// Whether a value of `t` keeps a borrow for changing (`&'a mut Player p;`),
/// which cannot be copied (like Rust's `&mut T`).
fn keeps_mut_borrow(t: Type) -> bool {
    holds_in(t, &mut Vec::new(), &|t| match t {
        Type::Borrow(b) => crate::types::borrow_info(b).1,
        Type::Closure(id) => crate::types::closure(id).captures.iter().any(|c| c.mode == crate::types::Capture::Mut || c.ty.reference == RefKind::Mut),
        t => matches!(t.amp(), Some((_, true))),
    })
}

/// Whether something can be changed through a value of `t`: a borrow for changing or a pointer.
pub(crate) fn changes_through(t: Type) -> bool {
    keeps_mut_borrow(t) || holds_in(t, &mut Vec::new(), &|t| matches!(t, Type::Ptr(_) | Type::Unknown))
}

/// Whether the type depends on a type parameter (`T[N]`).
pub(crate) fn is_generic(t: Type) -> bool {
    holds_in(t, &mut Vec::new(), &|t| match t {
        Type::Param(_) => true,
        Type::Array(id) => crate::types::len_param(crate::types::array_info(id).1).is_some(),
        _ => false,
    })
}

/// Whether `t` is, or holds, the type `part`.
fn holds_type(t: Type, part: Type) -> bool {
    holds_in(t, &mut Vec::new(), &|x| x == part)
}

/// Whether `t` is, or holds, a type for which `leaf` is true.
pub(crate) fn holds_in(t: Type, seen: &mut Vec<Type>, leaf: &dyn Fn(Type) -> bool) -> bool {
    if seen.contains(&t) {
        return false;
    }
    let carries_borrow_in = |t: Type, seen: &mut Vec<Type>| holds_in(t, seen, leaf);
    match t {
        t if leaf(t) => true,
        Type::Closure(id) => crate::types::closure(id).captures.into_iter().any(|c| c.mode == crate::types::Capture::Value && !c.ty.is_ref() && carries_borrow_in(c.ty.base, seen)),
        Type::Tuple(id) => tuple_elems(id).into_iter().any(|x| carries_borrow_in(x, seen)),
        Type::Array(_) | Type::Slice(_) => t.elem().is_some_and(|e| carries_borrow_in(e, seen)),
        Type::Result(id) => {
            let (ok, err) = result_types(id);
            carries_borrow_in(ok, seen) || carries_borrow_in(err, seen)
        }
        // A generic type borrows when what it is made for borrows (`List<Token>`,
        // `Box<string>`), whatever it keeps inside.
        Type::Struct(id) => {
            seen.push(t);
            let args = crate::types::instance_of(id).map(|i| i.1).unwrap_or_default();
            args.into_iter().any(|a| matches!(a, crate::types::GArg::Type(x) if carries_borrow_in(x, seen)))
                || crate::types::struct_fields(id).into_iter().any(|x| carries_borrow_in(x, seen))
        }
        Type::Enum(id) => {
            seen.push(t);
            let args = crate::types::enum_instance_of(id).map(|i| i.1).unwrap_or_default();
            args.into_iter().any(|a| matches!(a, crate::types::GArg::Type(x) if carries_borrow_in(x, seen)))
                || enum_payloads(id).into_iter().any(|x| carries_borrow_in(x, seen))
        }
        _ => false,
    }
}

fn is_array_like(t: Type) -> bool {
    matches!(t, Type::Array(_) | Type::Slice(_))
}

/// Where only a raw pointer makes sense (an argument for C or `asm`), `&x` is one.
fn amp_as_ptr(e: &Spanned<Expr>) -> Option<Ty> {
    matches!(e.0, Expr::AddrOf { .. }).then(|| Ty::value(intern_ptr(Type::Void, false)))
}

fn plain(t: Type) -> (Ty, Vec<Origin>) {
    (Ty::value(t), Vec::new())
}

fn unknown() -> (Ty, Vec<Origin>) {
    (Ty::unknown(), Vec::new())
}

/// The type `this` has inside a method.
fn receiver_ty(mode: Mode, t: Type) -> Ty {
    let reference = match mode {
        Mode::Read => RefKind::Shared,
        Mode::Mut => RefKind::Mut,
        Mode::Own => RefKind::None,
    };
    Ty { base: t, reference }
}

/// `x`, `p.pos.x`, `a[i]` as text, for messages. `None` if the expression is not a place.
fn place_text(e: &Expr) -> Option<String> {
    match e {
        Expr::Var(n) => Some(n.clone()),
        Expr::Field { base, field } => Some(format!("{}.{}", place_text(&base.0)?, field.0)),
        Expr::Index { base, index } => Some(format!(
            "{}[{}]",
            place_text(&base.0)?,
            expr_text(&index.0).unwrap_or("..".to_string())
        )),
        _ => None,
    }
}

/// `place_text` of a place that goes through borrows and pointers: `r.p.name`, `(*p).name`.
fn way_text(e: &Spanned<Expr>) -> Option<String> {
    match &e.0 {
        Expr::Field { base, field } => Some(format!("{}.{}", way_text(base)?, field.0)),
        Expr::Index { base, index } => Some(format!("{}[{}]", way_text(base)?, expr_text(&index.0).unwrap_or("..".to_string()))),
        // (without a star in the source: the compiler put it in)
        Expr::Deref(p) if p.1.start <= e.1.start => way_text(p),
        Expr::Deref(p) => Some(format!("(*{})", way_text(p)?)),
        x => place_text(x),
    }
}

fn place_string(p: &Place) -> String {
    p.text()
}

/// `mut x` → `x`, `own x` → `x`: the argument without its marker, used after
/// reporting a wrong marker so the rest of the check can continue.
fn strip_marker(e: &Spanned<Expr>) -> Spanned<Expr> {
    match &e.0 {
        Expr::MutRef(place) => {
            let inner = place.to_expr();
            (inner.0, e.1.clone())
        }
        Expr::Own(inner) => (inner.0.clone(), e.1.clone()),
        Expr::MutOf(inner) if is_deref_place(&inner.0) => (inner.0.clone(), e.1.clone()),
        Expr::Slice {
            base,
            lo,
            hi,
            inclusive,
            mutable: true,
        } => (
            Expr::Slice {
                base: base.clone(),
                lo: lo.clone(),
                hi: hi.clone(),
                inclusive: *inclusive,
                mutable: false,
            },
            e.1.clone(),
        ),
        _ => e.clone(),
    }
}

/// `mut x`, `mut a[1..3]` – an argument lent for changing.
fn is_mut_arg(e: &Expr) -> bool {
    matches!(e, Expr::MutRef(_) | Expr::Slice { mutable: true, .. })
}

/// Names of the `extern "C"` functions of the program.
fn program_c_fns(program: &Program) -> HashSet<String> {
    program.funcs.iter().filter(|f| f.c_abi).map(|f| f.name.0.clone()).collect()
}

/// Names of the functions and methods marked `unsafe`.
fn program_unsafe_fns(program: &Program) -> HashSet<String> {
    let funcs = program.funcs.iter().filter(|f| f.is_unsafe).map(|f| f.name.0.clone());
    let impls = program.impls.iter().flat_map(|i| i.methods.iter().filter(|m| m.func.is_unsafe).map(|m| format!("{}::{}", i.target.0, m.func.name.0)));
    let traits = program.traits.iter().flat_map(|t| t.methods.iter().filter(|m| m.func.is_unsafe).map(|m| format!("{}::{}", t.name.0, m.func.name.0)));
    funcs.chain(impls).chain(traits).collect()
}

impl Checker<'_> {
    fn err(&mut self, span: &Span, msg: impl Into<String>) -> &mut Diag {
        self.errors.push(Diag::new(span.clone(), msg));
        self.errors.last_mut().unwrap()
    }

    fn take_origins(&mut self) -> Vec<Origin> {
        std::mem::take(&mut self.origins)
    }

    // ----- structs, aliases and types -------------------------------------

    fn declare_structs(&mut self, program: &Program) {
        for s in &program.structs {
            let (name, span) = &s.name;
            if Type::from_name(name).is_some() {
                self.err(span, format!("`{name}` is a built-in type and cannot be redefined"));
                continue;
            }
            if self.struct_ids.contains_key(name) {
                self.err(span, format!("struct `{name}` is defined more than once"));
                continue;
            }
            if name == "Option" {
                self.err(span, "`Option` is a built-in type and cannot be redefined")
                    .help("give your struct another name");
                continue;
            }
            if !s.generics.is_empty() {
                self.declare_generic_struct(s);
                continue;
            }
            if let Some(w) = s.wheres.first() {
                self.err(&w.param.1, format!("struct `{name}` has no type parameters, so it cannot have `where`"))
                    .help(format!("declare them after the name: `struct {name}<{}> where ...`", w.param.0));
            }
            let id = register_struct(name, s.copy);
            if s.packed {
                crate::types::set_packed(id);
            }
            if s.union {
                crate::types::set_union(id);
            }
            if let Some((n, _)) = s.align {
                crate::types::set_align(Type::Struct(id), n);
            }
            self.struct_names.insert(id, name.clone());
            self.struct_ids.insert(name.clone(), id);
            self.structs.insert(
                id,
                StructInfo {
                    name: name.clone(),
                    fields: Vec::new(),
                },
            );
        }
    }

    fn declare_enums(&mut self, program: &Program) {
        for e in &program.enums {
            let (name, span) = &e.name;
            if name == "Option" && !span.is_empty() {
                self.err(span, "`Option` is a built-in type and cannot be redefined")
                    .help("use `Option<T>` with `Some(value)` / `None`, or give your enum another name");
                continue;
            }
            if Type::from_name(name).is_some() {
                self.err(span, format!("`{name}` is a built-in type and cannot be redefined"));
                continue;
            }
            if self.struct_ids.contains_key(name) {
                self.err(span, format!("`{name}` is already the name of a struct"));
                continue;
            }
            if self.enum_ids.contains_key(name) {
                self.err(span, format!("enum `{name}` is defined more than once"));
                continue;
            }
            let has_data = e.variants.iter().any(|v| !matches!(v.data, VariantData::None));
            if !e.generics.is_empty() {
                self.declare_generic_enum(e, e.copy.is_some() || !has_data, has_data);
                continue;
            }
            if let Some(w) = e.wheres.first() {
                self.err(&w.param.1, format!("enum `{name}` has no type parameters, so it cannot have `where`"))
                    .help(format!("declare them after the name: `enum {name}<{}> where ...`", w.param.0));
            }
            let id = register_enum(name, e.copy.is_some() || !has_data);
            if let Some((n, _)) = e.align {
                crate::types::set_align(Type::Enum(id), n);
            }
            self.enum_ids.insert(name.clone(), id);
            self.enums.insert(
                id,
                EnumInfo {
                    name: name.clone(),
                    variants: Vec::new(),
                    has_data,
                    repr: Type::I32,
                    default: None,
                },
            );
        }
    }

    /// `#[align(N)]` cannot stand with `#[packed]`, and a packed struct cannot
    /// hold a type with it, like in Rust.
    fn check_alignments(&mut self, program: &Program) {
        for s in program.structs.iter().filter(|s| s.packed) {
            if let Some((_, span)) = &s.align {
                self.err(span, format!("`{}` cannot be `#[packed]` and have `#[align]`", s.name.0))
                    .label("one leaves no unused bytes, the other adds them")
                    .help("keep one of the two; to align a packed struct put it into another struct with `#[align(...)]`");
                continue;
            }
            let Some(&id) = self.struct_ids.get(&s.name.0) else { continue };
            for (f, t) in s.fields.iter().zip(crate::types::struct_fields(id)) {
                if let Some(a) = crate::types::aligned_part(t) {
                    self.err(&f.ty.1, format!("the packed struct `{}` cannot hold `{a}`, which has `#[align]`", s.name.0))
                        .label("fields of a packed struct lie at any address")
                        .help(format!("remove `#[packed]`, or keep a pointer or a `Box<{a}>`"));
                }
            }
        }
    }

    /// Resolves the data of every variant and gives the variants their numbers.
    fn collect_variants(&mut self, program: &Program) {
        for e in &program.enums {
            let Some(&id) = self.enum_ids.get(&e.name.0) else {
                continue;
            };
            if !self.enums[&id].variants.is_empty() {
                continue; // a duplicate declaration
            }
            self.fields_of = Some(e.name.0.clone());
            let ename = e.name.0.clone();
            let has_data = self.enums[&id].has_data;
            let gscope = self.generic_enums.get(&ename).map(|g| g.scope.clone());
            if let Some(sc) = &gscope {
                self.generic_scope.push(sc.clone());
            }
            // An enum without variants (like Rust's `Infallible`) has no values: a
            // `Result<T, Infallible>` can never be `Err`.
            if e.variants.is_empty() && (e.repr.is_some() || e.default.is_some()) {
                self.err(&e.name.1, format!("enum `{ename}` has no variants, so it has no numbers or default"));
            }

            // The number type: written after `:`, or chosen from the values.
            let mut repr = None;
            if let Some((rname, rspan)) = &e.repr {
                match Type::from_name(rname) {
                    Some(t) if t.is_int() => repr = Some(t),
                    _ => {
                        self.err(rspan, format!("the type of an enum's values must be an integer type, not `{rname}`"))
                            .help("e.g. `enum Status : u8 { ... }`");
                    }
                }
                if has_data {
                    self.err(rspan, format!("enum `{ename}` carries data, so its variants have no numbers"))
                        .help("only an enum whose variants carry no data can have a number type");
                }
            }
            if let Some(c) = &e.copy {
                if !has_data {
                    self.err(c, format!("`copy` is not needed: enum `{ename}` carries no data, so it is always copied"))
                        .help("remove `copy`");
                }
            }

            let mut seen: HashMap<String, Span> = HashMap::default();
            let mut values: Vec<(i128, String)> = Vec::new();
            let mut variants = Vec::new();
            let mut next: i128 = 0;
            let mut payloads = Vec::new();
            for v in &e.variants {
                let vname = &v.name.0;
                if let Some(first) = seen.get(vname).cloned() {
                    self.err(&v.name.1, format!("variant `{vname}` is declared twice"))
                        .note(first, "first declared here");
                    continue;
                }
                seen.insert(vname.clone(), v.name.1.clone());
                if vname == "from" || vname == "_" {
                    self.err(&v.name.1, format!("`{vname}` cannot be the name of a variant"))
                        .help(if vname == "from" { "`from` is the built-in function `Enum::from(n)`" } else { "`_` stands for every other case in `match`" });
                }
                let kind = match &v.data {
                    VariantData::None => VKind::Unit,
                    VariantData::Tuple(ts) => {
                        let mut out = Vec::new();
                        for t in ts {
                            out.push(self.payload_type(t, e, &format!("`{vname}`")));
                        }
                        VKind::Tuple(out)
                    }
                    VariantData::Named(fs) => {
                        let mut out: Vec<(String, Ty)> = Vec::new();
                        for f in fs {
                            if out.iter().any(|(n, _)| *n == f.name.0) {
                                self.err(&f.name.1, format!("field `{}` is declared twice", f.name.0));
                                continue;
                            }
                            let t = self.payload_type(&f.ty, e, &format!("field `{}`", f.name.0));
                            out.push((f.name.0.clone(), t));
                        }
                        VKind::Named(out)
                    }
                };
                match &kind {
                    VKind::Unit => {}
                    VKind::Tuple(ts) => payloads.extend(ts.iter().map(|t| t.base)),
                    VKind::Named(fs) => payloads.extend(fs.iter().map(|f| f.1.base)),
                }
                let value = match &v.value {
                    Some((text, negative, vspan)) => {
                        if has_data {
                            self.err(vspan, format!("enum `{ename}` carries data, so its variants cannot have numbers"))
                                .help("remove `= ...`; only an enum whose variants carry no data has numbers");
                        }
                        match parse_int_literal(text).and_then(|u| i128::try_from(u).ok()) {
                            Some(u) => {
                                if *negative {
                                    -u
                                } else {
                                    u
                                }
                            }
                            None => {
                                self.err(vspan, format!("the value `{text}` is too large"));
                                next
                            }
                        }
                    }
                    None => next,
                };
                if !has_data {
                    if let Some((_, other)) = values.iter().find(|(n, _)| *n == value) {
                        let span = v.value.as_ref().map(|x| x.2.clone()).unwrap_or(v.name.1.clone());
                        let help = if v.value.is_some() {
                            "every variant needs its own number, so `(T)n` and `T::from(n)` know which one is meant".to_string()
                        } else {
                            format!("`{vname}` gets the number after the previous variant; give it its own with `{vname} = ...`")
                        };
                        self.err(&span, format!("variants `{other}` and `{vname}` have the same number {value}"))
                            .help(help);
                    }
                    if let Some(t) = repr {
                        if !fits(value, t) {
                            let span = v.value.as_ref().map(|x| x.2.clone()).unwrap_or(v.name.1.clone());
                            self.err(&span, format!("the number {value} of `{vname}` does not fit into `{t}`"))
                                .label(format!("out of range for `{t}`"));
                        }
                    }
                }
                values.push((value, vname.clone()));
                next = value.saturating_add(1);
                variants.push(VariantInfo {
                    name: vname.clone(),
                    kind,
                    value,
                });
            }
            let repr = repr.unwrap_or_else(|| {
                // C#-like: `i32`, unless the numbers need more.
                [Type::I32, Type::I64, Type::U64]
                    .into_iter()
                    .find(|t| values.iter().all(|(v, _)| fits(*v, *t)))
                    .unwrap_or(Type::I128)
            });

            let mut default = None;
            if let Some((dname, dspan)) = &e.default {
                if has_data {
                    self.err(dspan, format!("enum `{ename}` carries data, so it cannot have a default for `({ename})n`"))
                        .help("remove `= ...;` after `}`");
                } else {
                    match variants.iter().position(|v| v.name == *dname) {
                        Some(i) => default = Some(i),
                        None => {
                            self.err(dspan, format!("enum `{ename}` has no variant `{dname}`"))
                                .label("the default must be one of the variants");
                        }
                    }
                }
            }
            if gscope.is_some() {
                self.generic_scope.pop();
            }
            set_enum_payloads(id, payloads);
            let info = self.enums.get_mut(&id).unwrap();
            info.variants = variants;
            info.repr = repr;
            info.default = default;
        }
        self.fill_pending_enum_instances();
    }

    /// The type of data a variant carries; a `copy enum` needs copy data.
    /// The type of a struct field or of data in a variant; `example` shows how
    /// to write one that borrows for changing.
    fn stored_type(&mut self, t: &Spanned<TypeExpr>, example: &str) -> Ty {
        let ty = self.resolve_type(t, false, false).unwrap_or(Ty::unknown());
        if type_mark(&t.0) == Mode::Mut {
            if let Some(d) = self.errors.iter_mut().rev().find(|d| d.span == t.1) {
                d.help = Some(format!("data that borrows for changing is written with `&`: `{example}`"));
            }
        }
        ty
    }

    fn payload_type(&mut self, t: &Spanned<TypeExpr>, e: &EnumDecl, what: &str) -> Ty {
        let mut ty = self.stored_type(t, &format!("&mut {}", with_mark(&t.0, Mode::Read)));
        if ty.base.has_slice() {
            let elem = ty.base.elem().map(|e| e.to_string()).unwrap_or("i32".into());
            self.err(&t.1, format!("{what} cannot be a slice `{}`", ty.base))
                .label("a slice only borrows an array; a variant must own its data")
                .help(format!("write the borrow with `&`: `&{elem}[]`, or give the array a length, e.g. `{elem}[10]`"));
            ty = Ty::unknown();
        }
        if e.copy.is_some() && !ty.is_copy() && !ty.is_unknown() {
            let help = match ty.base {
                Type::Struct(_) => format!(
                    "mark `{ty}` as `copy struct` too (if it contains only copy types), or remove `copy` from `{}` – it will then be borrowed, or moved with `own`",
                    e.name.0
                ),
                _ => format!(
                    "a `copy enum` can hold only numbers, `bool`, functions, copy structs, other copy enums and tuples of them; remove `copy` from `{}` – it will then be borrowed, or moved with `own`",
                    e.name.0
                ),
            };
            self.err(&t.1, format!("{what} has type `{ty}`, which is not copy"))
                .label(format!("`{}` is a `copy enum`, so its data must be copy types", e.name.0))
                .help(help);
        }
        ty
    }

    fn collect_aliases(&mut self, program: &Program) {
        for a in &program.aliases {
            let (name, span) = &a.name;
            if Type::from_name(name).is_some() {
                self.err(span, format!("`{name}` is a built-in type and cannot be redefined"));
                continue;
            }
            if self.struct_ids.contains_key(name) {
                self.err(span, format!("`{name}` is already the name of a struct"));
                continue;
            }
            if self.enum_ids.contains_key(name) {
                self.err(span, format!("`{name}` is already the name of an enum"));
                continue;
            }
            if let Some(first) = self.alias_decls.get(name) {
                let first_span = first.name.1.clone();
                self.err(span, format!("type alias `{name}` is defined more than once"))
                    .note(first_span, "first defined here");
                continue;
            }
            self.alias_decls.insert(name.clone(), a.clone());
        }
        // Resolve every alias once, so errors in unused aliases are reported too.
        let names: Vec<String> = self.alias_decls.keys().cloned().collect();
        for name in names {
            let span = self.alias_decls[&name].name.1.clone();
            self.resolve_named(&name, &span);
        }
    }

    fn collect_struct_fields(&mut self, program: &Program) {
        for s in &program.structs {
            let Some(&id) = self.struct_ids.get(&s.name.0) else {
                continue;
            };
            if self.structs[&id].fields.len() > 0 || self.struct_names.get(&id) != Some(&s.name.0) {
                continue; // a duplicate declaration
            }
            self.fields_of = Some(s.name.0.clone());
            let generic_scope = self.generic_structs.get(&s.name.0).map(|g| g.scope.clone());
            if let Some(scope) = &generic_scope {
                self.generic_scope.push(scope.clone());
            }
            let mut fields = Vec::new();
            let mut names = HashSet::default();
            for f in &s.fields {
                if !names.insert(f.name.0.clone()) {
                    self.err(&f.name.1, format!("field `{}` is declared twice", f.name.0));
                    continue;
                }
                let mut t = self.stored_type(&f.ty, &format!("&mut {} {};", with_mark(&f.ty.0, Mode::Read), f.name.0));
                if matches!(t.base, Type::Borrow(_)) {
                    self.borrow_fields.insert((s.name.0.clone(), f.name.0.clone()));
                }
                if t.base.has_slice() {
                    let elem = t.base.elem().map(|e| e.to_string()).unwrap_or("i32".into());
                    self.err(&f.ty.1, format!("field `{}` cannot be a slice `{}`", f.name.0, t.base))
                        .label("a slice only borrows an array; a struct must own its values")
                        .help(format!("write the borrow with `&`: `&{elem}[] {0};`, or give the array a length, e.g. `{elem}[10] {0};`", f.name.0));
                    t = Ty::unknown();
                }
                if s.copy && !t.is_copy() && !t.is_unknown() {
                    let help = match t.base {
                        Type::Param(_) => format!("require it: `where {t} : Copy` after `struct {}<...>`", s.name.0),
                        Type::Struct(_) => format!(
                            "mark `{t}` as `copy struct` too (if it contains only copy types), or remove `copy` from `{}` – it will then be borrowed, or moved with `own`",
                            s.name.0
                        ),
                        _ => format!(
                            "a `copy struct` can hold only numbers, `bool`, functions, other copy structs and tuples of them; remove `copy` from `{}` – it will then be borrowed, or moved with `own`",
                            s.name.0
                        ),
                    };
                    self.err(&f.ty.1, format!("field `{}` has type `{t}`, which is not copy", f.name.0))
                        .label(format!("`{}` is a `copy struct`, so this field must be a copy type", s.name.0))
                        .help(help);
                }
                fields.push((f.name.0.clone(), t));
            }
            if generic_scope.is_some() {
                self.generic_scope.pop();
            }
            crate::types::set_struct_fields(id, fields.iter().map(|f| f.1.base).collect());
        self.structs.get_mut(&id).unwrap().fields = fields;
            if generic_scope.is_some() {
                self.find_const_fields(s);
            }
        }
        self.fill_pending_instances();
    }

    /// `undefined` was a part of the language once; there is a general way now.
    fn no_undefined(&mut self, span: &Span) {
        self.err(span, "there is no `undefined`")
            .label("a value must be here")
            .help("room for a value that comes later is `MaybeUninit<T>` (`use std::mem::MaybeUninit;`): `mut MaybeUninit<T[N]> room = own MaybeUninit::uninit();`");
    }

    /// The fields of a union may not need cleaning up (nobody would do it), and
    /// a union has at least one field. Checked once the impls are known.
    fn check_unions(&mut self, program: &Program) {
        for imp in program.impls.iter().filter(|i| i.trait_name.as_ref().is_some_and(|t| t.0 == "std::core::NoDrop")) {
            let has_drop = |i: &&crate::ast::ImplBlock| i.target.0 == imp.target.0 && i.trait_name.as_ref().is_some_and(|t| t.0 == "std::core::Drop");
            if let Some(d) = program.impls.iter().find(has_drop) {
                self.err(&imp.trait_name.as_ref().unwrap().1, format!("`{}` has both `NoDrop` and `Drop`", imp.target.0))
                    .label("says that a value is never cleaned up")
                    .note(d.trait_name.as_ref().unwrap().1.clone(), "says how a value is cleaned up")
                    .help("keep one of them");
            }
        }
        for s in program.structs.iter().filter(|s| s.union) {
            let Some(&id) = self.struct_ids.get(&s.name.0) else { continue };
            if s.fields.is_empty() {
                self.err(&s.name.1, format!("the union `{}` has no fields", s.name.0))
                    .help("a union needs at least one field");
            }
            for (f, t) in s.fields.iter().zip(crate::types::struct_fields(id)) {
                if !crate::types::union_part(t) {
                    let help = match t {
                        Type::Param(_) => format!("require it (`where {t} : Copy`), or wrap it: `ManuallyDrop<{t}> {};` (`use std::mem::ManuallyDrop;`)", f.name.0),
                        _ => format!("wrap it: `ManuallyDrop<{t}> {};` (`use std::mem::ManuallyDrop;`) and clean it up yourself, or use a copy type; a type of yours can have `impl NoDrop`", f.name.0),
                    };
                    self.err(&f.ty.1, format!("field `{}` of the union `{}` has type `{t}`, which may need cleaning up", f.name.0, s.name.0))
                        .label("a union does not know which field holds a value, so it cleans up none")
                        .help(help);
                }
            }
        }
    }

    /// An empty value of type `t`, for the interpreter.
    fn shape_of(&mut self, t: Type) -> EmptyShape {
        match t {
            Type::Struct(id) => {
                let union = crate::types::is_union(id);
                let fields = crate::types::struct_fields(id).into_iter().map(|f| if union { EmptyShape::Empty } else { self.shape_of(f) }).collect();
                EmptyShape::Struct(self.base_struct_name(id), fields, self.kept_args(id))
            }
            Type::Tuple(id) => EmptyShape::Tuple(tuple_elems(id).into_iter().map(|t| self.shape_of(t)).collect()),
            Type::Array(id) => {
                let (elem, len) = array_info(id);
                let n = match crate::types::len_param(len) {
                    Some(c) => ConstArg::Param(crate::types::const_param(c).0),
                    None => ConstArg::Value(len as i128),
                };
                EmptyShape::Array(n, Box::new(self.shape_of(elem)))
            }
            _ => EmptyShape::Empty,
        }
    }

    /// Structs and enums stored directly inside a struct or an enum.
    fn parts_of(&self, t: Type) -> Vec<Type> {
        let types: Vec<Type> = match t {
            Type::Struct(id) => self.structs[&id].fields.iter().map(|f| f.1.base).collect(),
            Type::Enum(id) => match self.enums.get(&id) {
                Some(e) => e
                    .variants
                    .iter()
                    .flat_map(|v| match &v.kind {
                        VKind::Unit => Vec::new(),
                        VKind::Tuple(ts) => ts.iter().map(|t| t.base).collect(),
                        VKind::Named(fs) => fs.iter().map(|f| f.1.base).collect(),
                    })
                    .collect(),
                None => Vec::new(),
            },
            _ => Vec::new(),
        };
        types.into_iter().flat_map(named_in).collect()
    }

    fn type_name(&self, t: Type) -> String {
        match t {
            Type::Struct(id) => self.structs[&id].name.clone(),
            Type::Enum(id) => self.enums.get(&id).map(|e| e.name.clone()).unwrap_or_default(),
            _ => t.to_string(),
        }
    }

    /// Whether `target` can be reached from `current` (path of types on the way).
    fn contains_type(&self, current: Type, target: Type, path: &mut Vec<Type>, seen: &mut HashSet<Type>) -> bool {
        if !seen.insert(current) {
            return false;
        }
        for inner in self.parts_of(current) {
            path.push(inner);
            if inner == target || self.contains_type(inner, target, path, seen) {
                return true;
            }
            path.pop();
        }
        false
    }

    /// A struct or an enum must not contain itself (it would have infinite size).
    fn check_type_cycles(&mut self, program: &Program) {
        let mut named: Vec<(Type, Span, &str)> = Vec::new();
        for s in &program.structs {
            if let Some(&id) = self.struct_ids.get(&s.name.0) {
                named.push((Type::Struct(id), s.name.1.clone(), "struct"));
            }
        }
        for e in &program.enums {
            if let Some(&id) = self.enum_ids.get(&e.name.0) {
                named.push((Type::Enum(id), e.name.1.clone(), "enum"));
            }
        }
        for (t, span, word) in named {
            let mut path = Vec::new();
            if self.contains_type(t, t, &mut path, &mut HashSet::default()) {
                let name = self.type_name(t);
                let names: Vec<String> = path.iter().map(|i| self.type_name(*i)).collect();
                let help = if word == "enum" {
                    "this would have infinite size; a variant cannot hold its own enum (a `Box` for that is planned)"
                } else {
                    "this would have infinite size"
                };
                self.err(&span, format!("{word} `{name}` contains itself"))
                    .label(format!("{name} -> {}", names.join(" -> ")))
                    .help(help);
                if let Type::Enum(id) = t {
                    // Keep later checks from going round in circles.
                    set_enum_payloads(id, Vec::new());
                }
            }
        }
    }

    /// Resolves a type name: a built-in type, a struct or an alias (aliases can
    /// refer to aliases declared later; cycles are reported).
    fn resolve_named(&mut self, name: &str, span: &Span) -> Option<Ty> {
        if let Some(t) = Type::from_name(name) {
            return Some(Ty::value(t));
        }
        // `T::Output`: an associated type of a trait of `T`.
        if let Some((base, assoc)) = name.rsplit_once("::") {
            if let Some(GScope::Type(Type::Param(p))) = self.find_gscope(base) {
                return self.assoc_of_param(p, base, assoc, span).map(Ty::value);
            }
        }
        match self.find_gscope(name) {
            Some(GScope::Type(t)) => return Some(Ty::value(t)),
            Some(GScope::Const(_)) => {
                self.err(span, format!("`{name}` is a number parameter, not a type"))
                    .help(format!("use it as a length (`T[{name}]`) or as a value"));
                return None;
            }
            None => {}
        }
        if let Some(g) = self.generic_enums.get(name) {
            let names: Vec<&str> = g.params.iter().map(|p| p.0.as_str()).collect();
            let names = names.join(", ");
            let example = if name == "Option" { "Option<i32>".to_string() } else { format!("{name}<{names}>") };
            self.err(span, format!("`{name}` needs its type arguments"))
                .label(format!("`{name}` is generic"))
                .help(format!("write e.g. `{example}` with real types for {names}"));
            return None;
        }
        if let Some(g) = self.generic_structs.get(name) {
            let names: Vec<&str> = g.params.iter().map(|p| p.0.as_str()).collect();
            let names = names.join(", ");
            self.err(span, format!("`{name}` needs its type arguments"))
                .label(format!("`{name}` is generic"))
                .help(format!("write e.g. `{name}<{names}>` with real types for {names}"));
            return None;
        }
        if self.traits.contains_key(name) {
            self.err(span, format!("`{name}` is a trait, not a type"))
                .help(format!("take any type that has it: `void fn f<T>(T x) where T : {name}`"));
            return None;
        }
        if let Some(&id) = self.struct_ids.get(name) {
            return Some(Ty::value(Type::Struct(id)));
        }
        if let Some(&id) = self.enum_ids.get(name) {
            return Some(Ty::value(Type::Enum(id)));
        }
        if let Some(t) = self.aliases.get(name) {
            return *t;
        }
        let Some(decl) = self.alias_decls.get(name).cloned() else {
            let d = self.err(span, format!("unknown type `{name}`"));
            d.label("not a known type");
            if name == "Result" {
                d.help("write the value and error type: `Result<i32, string>`");
            }
            return None;
        };
        if self.resolving.iter().any(|n| n == name) {
            let mut path = self.resolving.clone();
            path.push(name.to_string());
            self.err(&decl.name.1, format!("type alias `{name}` refers to itself"))
                .label(path.join(" -> "));
            self.aliases.insert(name.to_string(), None);
            return None;
        }
        self.resolving.push(name.to_string());
        let t = self.resolve_type(&decl.target, true, false);
        self.resolving.pop();
        self.aliases.insert(name.to_string(), t);
        t
    }


    /// Resolves a written type. `is_return` marks a return type: there a move type
    /// is a borrow unless written `own T` (a new value) or `mut T` (a borrow for
    /// changing). Simple types are always plain values.
    fn resolve_type(
        &mut self,
        (te, span): &Spanned<TypeExpr>,
        allow_void: bool,
        is_return: bool,
    ) -> Option<Ty> {
        let t = match te {
            // The lifetime says only what the value borrows; the type is the same.
            TypeExpr::Lifetime { inner, .. } => return self.resolve_type(inner, allow_void, is_return),
            TypeExpr::Value { text, .. } => {
                self.err(span, format!("expected a type, found the number `{text}`"))
                    .help("only a constant parameter (`usize N` in `<T, usize N>`) takes a number");
                return None;
            }
            TypeExpr::Named { .. } | TypeExpr::Tuple { .. } | TypeExpr::Generic { .. } | TypeExpr::Array { .. } => {
                let (t, mark) = match te {
                    TypeExpr::Array { elem, len, calc, mark } => {
                        let et = self.resolve_type(elem, false, false)?;
                        if et.base.has_slice() {
                            self.err(span, format!("`{}` is not a valid type: only the first `[ ]` can be empty", te))
                                .label("a slice `[]` cannot be stored inside an array")
                                .help("`i32[][3]` is a slice of rows of 3; every other dimension needs a length");
                            return None;
                        }
                        let const_len = match len {
                            Some((text, _)) => match self.find_gscope(text) {
                                Some(GScope::Const(c)) => Some(crate::types::PARAM_LEN + c),
                                _ => None,
                            },
                            None => None,
                        };
                        let t = match len {
                            None => intern_slice(et.base),
                            Some(_) if const_len.is_some() => intern_array(et.base, const_len.unwrap()),
                            Some((text, lspan)) => {
                                let n = if calc.is_none() && text.starts_with(|c: char| c.is_ascii_digit()) {
                                    parse_int_literal(text)
                                } else {
                                    let v = match calc {
                                        Some(c) => self.calc_len(c),
                                        None => self.const_len(text, lspan),
                                    };
                                    let v = match v {
                                        Length::Number(v) => v,
                                        Length::Open => return Some(Ty::unknown()),
                                        _ => return None,
                                    };
                                    if v < 0 {
                                        self.err(lspan, format!("an array cannot have {v} elements"))
                                            .help(format!("`{text}` is {v}; a length must not be negative"));
                                        return None;
                                    }
                                    Some(v as u128)
                                };
                                let n = n.filter(|n| *n <= i32::MAX as u128);
                                let Some(n) = n else {
                                    self.err(lspan, format!("array length `{text}` is too large"))
                                        .help(format!("the largest length is {}", i32::MAX));
                                    return None;
                                };
                                intern_array(et.base, n as usize)
                            }
                        };
                        if et.is_unknown() {
                            (Ty::unknown(), mark)
                        } else {
                            (Ty::value(t), mark)
                        }
                    }
                    TypeExpr::Named { name, mark, legacy } => {
                        let t = self.resolve_named(name, span)?;
                        match legacy {
                            Some(OldType::Ref) => {
                                self.err(span, "Flint has no `ref` any more")
                                    .help(format!(
                                        "a function returns a borrow by default: write `{name} fn ...`; `own {name} fn ...` returns a new value, `mut {name} fn ...` a borrow for changing"
                                    ));
                            }
                            None => {}
                        }
                        (t, mark)
                    }
                    TypeExpr::Tuple { elems, mark } => {
                        let mut bases = Vec::new();
                        let mut ok = true;
                        for e in elems {
                            match self.resolve_type(e, false, false) {
                                Some(t) => bases.push(t.base),
                                None => ok = false,
                            }
                        }
                        if !ok {
                            return None;
                        }
                        if bases.contains(&Type::Unknown) {
                            (Ty::unknown(), mark)
                        } else {
                            (Ty::value(intern_tuple(bases)), mark)
                        }
                    }
                    TypeExpr::Generic { name, args, mark } if name != "Result" && self.generic_structs.contains_key(name) => {
                        (self.generic_struct_type(name, args, span)?, mark)
                    }
                    TypeExpr::Generic { name, args, mark } if self.generic_enums.contains_key(name) => {
                        (self.generic_enum_type(name, args, span)?, mark)
                    }
                    TypeExpr::Generic { name, args, mark } => {
                        if name != "Result" {
                            if self.struct_ids.contains_key(name) || self.enum_ids.contains_key(name) {
                                self.err(span, format!("`{name}` has no type parameters"))
                                    .help(format!("write just `{name}`"));
                                return None;
                            }
                            self.err(span, format!("`{name}` does not take type arguments `<...>`"))
                                .help("only `Result<T, E>`, `Option<T>` and generic structs and enums have them");
                            return None;
                        }
                        if args.len() != 2 {
                            self.err(span, "`Result` needs two types: the value and the error")
                                .help("e.g. `Result<i32, string>`");
                            return None;
                        }
                        let ok = self.resolve_type(&args[0], false, false);
                        let err = self.resolve_type(&args[1], false, false);
                        let (ok, err) = (ok?, err?);
                        if ok.is_unknown() || err.is_unknown() {
                            (Ty::unknown(), mark)
                        } else {
                            (Ty::value(intern_result(ok.base, err.base)), mark)
                        }
                    }
                    _ => unreachable!(),
                };
                if !matches!(te, TypeExpr::Array { .. }) && t.base.has_slice() {
                    self.err(span, format!("`{}` cannot hold a slice", t.base))
                        .label("a slice only borrows an array, it cannot be stored")
                        .help("write the borrow with `&`: `&i32[]`, or use an array with a length, e.g. `i32[3]`");
                    return None;
                }
                let word = if *mark == Mode::Own { "own" } else { "mut" };
                if !is_return {
                    if *mark != Mode::Read {
                        self.err(span, format!("`{word}` before a type is only allowed on the return type of a function"))
                            .help("a variable borrows or owns because of how it is bound: `v := x` reads, `v := mut x` changes, `v := own x` takes over");
                    }
                    return Some(t);
                }
                if t.is_unknown() {
                    return Some(t);
                }
                if matches!(t.base, Type::Slice(_)) && *mark == Mode::Own {
                    self.err(span, format!("a slice `{}` only borrows, so it cannot be returned as a new value", t.base))
                        .help(format!("remove `own` to return a part of a parameter, or return an array with a length, e.g. `own {}[3] fn ...`", t.base.elem().unwrap()));
                    return Some(Ty { base: t.base, reference: RefKind::Shared });
                }
                if t.is_copy() {
                    match mark {
                        Mode::Read => {}
                        // (the function of a constant is written `own T` for every type)
                        Mode::Own if self.const_rets.contains(&(span.start, span.end)) => {}
                        Mode::Own => {
                            self.err(span, format!("`own` is not needed: `{}` is always returned as a copy", t.base))
                                .help("remove `own`");
                        }
                        // `mut i32 fn`: the place of a number, to write into
                        // (`counts["a"] += 1` through `indexMut`).
                        Mode::Mut => return Some(Ty { base: t.base, reference: RefKind::Mut }),
                    }
                    return Some(t);
                }
                let reference = match mark {
                    Mode::Read => RefKind::Shared,
                    Mode::Own => RefKind::None,
                    Mode::Mut => RefKind::Mut,
                };
                Ty {
                    base: t.base,
                    reference,
                }
            }
            TypeExpr::Ptr { elem, writable, amp: true, mark, .. } => {
                return self.resolve_ref(te, elem, *writable, *mark, span);
            }
            TypeExpr::Ptr { elem, writable, mark, old, .. } => {
                if let Some(old) = old {
                    let new_form = te.to_string();
                    let new_form = new_form.trim_start_matches("own ").trim_start_matches("mut ");
                    let var = if old.slot && old.var_mut { "mut " } else { "" };
                    let msg = match old.form {
                        OldPtrForm::Spaced => "the `*` of a pointer type is written together with the `const` / `mut` behind it, without a space",
                        _ => "a pointer type is now written `*const T` (read only) or `*mut T` (the data may be written)",
                    };
                    let help = if old.form == OldPtrForm::Spaced {
                        format!("write `{var}{new_form}`")
                    } else if old.slot && old.var_mut {
                        format!("write `mut {new_form}`: the `mut` in front says that the variable may point elsewhere, like for every other variable")
                    } else if old.slot {
                        format!("write `{new_form}`; `mut {new_form}` if the variable is to point elsewhere later")
                    } else {
                        format!("write `{new_form}`; the type is written the same way everywhere")
                    };
                    self.err(span, msg).label(format!("write `{var}{new_form}`")).help(help);
                    return None;
                }
                let et = self.resolve_type(elem, false, false)?;
                if et.is_unknown() {
                    return Some(Ty::unknown());
                }
                if et.base.has_slice() {
                    self.err(span, format!("a pointer cannot point to a slice `{}`", et.base))
                        .help(format!("point to its elements instead: `*const {}`", et.base.elem().unwrap_or(et.base)));
                    return None;
                }
                let t = intern_ptr(et.base, *writable);
                match mark {
                    Mode::Read => {}
                    Mode::Own => {
                        self.err(span, "`own` cannot be used on a pointer")
                            .label("a pointer never owns what it points to")
                            .help("remove `own`");
                    }
                    Mode::Mut => {
                        let what = if is_return { "a returned pointer is always a copy, so it cannot be `mut`" } else { "`mut` in front of a pointer type is written only on a variable or a parameter" };
                        let fixed = te.to_string();
                        let fixed = fixed.trim_start_matches("mut ");
                        self.err(span, what.to_string()).help(if is_return {
                            format!("write `{fixed}`; the caller decides with its own variable (`mut {fixed} p = f();`)")
                        } else {
                            format!("write `{fixed}`; whether a field or an element may be pointed elsewhere follows the variable that holds it (`mut s := ...`), like for every other field")
                        });
                    }
                }
                Ty::value(t)
            }
            TypeExpr::Func { ret, params, c_abi } => {
                let ret_ty = self.resolve_type(ret, true, true);
                let mut param_tys = Vec::new();
                for (mode, p) in params {
                    let t = self
                        .resolve_type(p, false, false)
                        .map(|t| self.param_ty(*mode, t, &p.1));
                    param_tys.push(t);
                }
                let ret_ty = ret_ty?;
                let param_tys: Option<Vec<Ty>> = param_tys.into_iter().collect();
                let param_tys = param_tys?;
                if ret_ty.is_ref() && !param_tys.iter().any(|p| p.is_ref()) {
                    self.err(span, "a function type without `own` returns a borrow, so it needs a borrowed parameter")
                        .help("write `own` before the return type to return a new value");
                    return None;
                }
                if *c_abi {
                    // C passes arguments by value and knows only some types.
                    for ((mode, p), t) in params.iter().zip(&param_tys) {
                        if *mode != Mode::Read {
                            self.err(&p.1, "a C function takes its arguments by value, so `mut`/`own` cannot be used")
                                .help("pass a pointer instead (`*mut i32`)");
                        } else if !t.is_unknown() && !self.c_type(t.base, false) {
                            self.err(&p.1, format!("C does not know the type `{t}`")).help("use numbers, `bool` or pointers");
                        }
                    }
                    if ret_ty.base != Type::Void && !self.c_type(ret_ty.base, false) {
                        self.err(&ret.1, format!("a C function cannot return `{ret_ty}`")).help("return numbers, `bool`, pointers or `void`");
                    }
                }
                Ty::value(intern_fn_abi(param_tys, ret_ty, *c_abi))
            }
        };
        if t.base == Type::Void && !allow_void {
            self.err(span, "`void` is not allowed here")
                .label("only functions can return `void`");
            return None;
        }
        Some(t)
    }

    /// The type a parameter has inside the function, from its mode.
    fn param_ty(&mut self, mode: Mode, t: Ty, span: &Span) -> Ty {
        let base = t.base;
        // A pointer parameter: `*mut u8 buf` may write the data, `*const u8 buf`
        // only reads it. `mut *mut u8 out` lends the caller's pointer variable (like `mut i32 x`).
        if let Some((elem, _)) = base.ptr() {
            if mode == Mode::Own {
                self.err(span, "`own` cannot be used on a pointer")
                    .label("a pointer never owns what it points to")
                    .help(format!("write `*const {elem} p` to read through it, or `*mut {elem} p` to write through it"));
                return t;
            }
        }
        if base.amp().is_some() {
            // `&mut i32 r`: the borrow itself is the value.
            if mode == Mode::Own {
                self.err(span, "`own` cannot be used on a borrow").label(format!("`{base}` only borrows")).help("remove `own`");
            }
            return Ty { base, reference: if mode == Mode::Mut { RefKind::Mut } else { RefKind::None } };
        }
        match mode {
            Mode::Read if Ty::value(base).is_copy() => Ty::value(base),
            Mode::Read => Ty {
                base,
                reference: RefKind::Shared,
            },
            Mode::Mut => Ty {
                base,
                reference: RefKind::Mut,
            },
            Mode::Own if matches!(base, Type::Slice(_)) => {
                self.err(span, format!("a slice `{base}` only borrows, so it cannot be an `own` parameter"))
                    .help(format!("write `{base} x` to read it or `mut {base} x` to change it, or use an array with a length to take your own"));
                Ty { base, reference: RefKind::Shared }
            }
            Mode::Own => {
                if Ty::value(base).is_copy() && base != Type::Unknown {
                    self.err(span, format!("`own` is not needed: `{base}` is copied automatically"))
                        .help("remove `own`");
                }
                Ty::value(base)
            }
        }
    }

    fn field_ty(&self, sid: usize, field: &str) -> Option<Ty> {
        self.structs
            .get(&sid)?
            .fields
            .iter()
            .find(|(n, _)| n == field)
            .map(|(_, t)| *t)
    }

    /// A field read: a field that keeps a borrow (`&'a Player p;`) gives the
    /// borrowed value, lent like a borrowed variable.
    fn read_field_ty(&self, sid: usize, field: &str) -> Option<Ty> {
        let t = self.field_ty(sid, field)?;
        Some(match t.base {
            Type::Borrow(b) => {
                let (inner, m) = crate::types::borrow_info(b);
                Ty { base: inner, reference: if m { RefKind::Mut } else { RefKind::Shared } }
            }
            _ => t,
        })
    }

    // ----- functions and methods -------------------------------------------

    /// Resolves parameter and return types of a function, method or lambda.
    fn resolve_signature(&mut self, f: &Func) -> (Vec<Ty>, Ty) {
        let ret = self.resolve_type(&f.ret, true, true).unwrap_or(Ty::unknown());
        if ret.reference == RefKind::Mut {
            if let Some(inner) = self.option_inner(ret.base).filter(|t| crate::types::may_be_copy(*t) && !matches!(t, Type::Unknown | Type::Borrow(_))) {
                // One way to write it: a copied value is lent as `&mut T`.
                self.err(&f.ret.1, format!("`mut Option<{inner}> fn` lends a value that is copied, or may be"))
                    .label(format!("the borrow inside is written `&mut {inner}`"))
                    .help(format!("write `Option<&mut {inner}> fn ...` and return `Some(&mut ...)`; the value is then changed with `*x = ...`"));
            }
        }
        let ret = self.borrowing_option(ret);
        let mut params = Vec::new();
        let mut names = HashSet::default();
        for p in &f.params {
            if !names.insert(p.name.0.clone()) {
                self.err(&p.name.1, format!("parameter `{}` is declared twice", p.name.0));
            }
            let t = match self.resolve_type(&p.ty, false, false) {
                Some(t) => {
                    let span = p.mode_span.clone().unwrap_or(p.ty.1.clone());
                    self.param_ty(p.mode, t, &span)
                }
                None => Ty::unknown(),
            };
            params.push(t);
        }
        (params, ret)
    }

    /// `const string fmt`: the parameter is read (not `mut`/`own`), of a type a
    /// value known when compiling can have, and not a pack.
    fn check_const_params(&mut self, f: &Func, key: &str, params: &[Ty]) {
        let mut at = Vec::new();
        for (i, (p, t)) in f.params.iter().zip(params).enumerate() {
            let Some(cs) = &p.const_span else { continue };
            if p.mode != Mode::Read || p.pack {
                self.err(cs, "a `const` parameter is a value known when compiling, so it cannot be `mut`, `own` or a pack");
                continue;
            }
            let b = t.base;
            if !t.is_unknown() && !(b.is_numeric() || b == Type::Bool || b == Type::Char || b == Type::Str) {
                self.err(&p.ty.1, format!("a `const` parameter cannot have the type `{b}`"))
                    .help("use a number, `bool`, `char` or `string`");
                continue;
            }
            if b == Type::Str && f.params.get(i + 1).is_some_and(|q| q.pack) {
                self.format_fns.insert(key.to_string(), i);
            }
            at.push(i);
        }
        if !at.is_empty() {
            self.const_params.insert(key.to_string(), at);
        }
    }

    /// The arguments of `const` parameters must be known when compiling: a
    /// literal, a `const` or a `const` parameter of the function around.
    fn check_const_args(&mut self, key: &str, args: &[Spanned<Expr>]) {
        let Some(at) = self.const_params.get(key).cloned() else { return };
        for i in at {
            let Some(a) = args.get(i) else { continue };
            if !self.is_const_arg(a) {
                let short = key.rsplit("::").next().unwrap_or(key);
                self.err(&a.1, format!("`{short}` needs this value when the program is compiled, but it is known only when the program runs"))
                    .help("write a literal (e.g. `\"{0} and {1}\"`), a `const`, or a `const` parameter of this function");
            }
        }
    }

    /// The format text of a call like `println("{0}", x)` (a `const string`
    /// parameter right before a pack): a call without it, or with a value in its
    /// place (`println(x)`), gets an error that shows the format form.
    fn format_text_arg(&mut self, shown: &str, fi: usize, args: &[Spanned<Expr>], span: &Span) -> bool {
        let short = shown.to_string();
        let before = if fi == 0 { String::new() } else { "..., ".to_string() };
        let Some(a) = args.get(fi) else {
            if args.len() == fi {
                self.err(span, format!("`{short}` needs a format text"))
                    .help(format!("write `{short}({before}\"\")` for an empty text, `{short}({before}\"{{0}}\", x)` to show a value"));
                return false;
            }
            return true;
        };
        let literal = matches!(&a.0, Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Char(_))
            || matches!(&a.0, Expr::Unary(UnOp::Neg, i) if matches!(i.0, Expr::Int(_) | Expr::Float(_)));
        if matches!(a.0, Expr::Str(_)) || matches!(a.0, Expr::Spread(_)) || (!literal && self.is_const_arg(a)) {
            return true;
        }
        let rest = if args.len() > fi + 1 { ", ..." } else { "" };
        let label = if literal { "this is a value, not a format text" } else { "this is known only when the program runs" };
        self.err(&a.1, format!("`{short}` takes a format text first and then the values"))
            .label(label)
            .help(format!("write `{short}({before}\"{{0}}\", value{rest})`; `{{0}}`, `{{1}}`... show the values after the text"));
        false
    }

    fn is_const_arg(&self, a: &Spanned<Expr>) -> bool {
        match &a.0 {
            Expr::Str(_) | Expr::Bytes(_) | Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Char(_) => true,
            Expr::Unary(UnOp::Neg, i) => matches!(i.0, Expr::Int(_) | Expr::Float(_)),
            Expr::Var(n) => match self.lookup(n) {
                Some(id) => self.vars[id].global == Some(GlobalKind::Const) || self.const_param_vars.contains(&id),
                None => false,
            },
            _ => false,
        }
    }

    /// `void fn log<Args...>(Args... args)`: the pack is the last parameter,
    /// its type is the pack of types and nothing else uses that pack. Records
    /// the function as variadic; `false` after an error.
    fn check_pack_decl(&mut self, f: &Func, key: &str) -> bool {
        let packs: Vec<&GenericParam> = f.generics.iter().filter(|g| g.pack).collect();
        let pack_params: Vec<(usize, &Param)> = f.params.iter().enumerate().filter(|(_, p)| p.pack).collect();
        if packs.is_empty() && pack_params.is_empty() {
            return true;
        }
        let name = f.name.0.rsplit("::").next().unwrap_or(&f.name.0).to_string();
        if let Some(g) = packs.iter().find(|g| g.const_ty.is_some()) {
            self.err(&g.name.1, "only a type parameter can stand for any number of types").help("write `<Args...>`");
            return false;
        }
        if packs.len() > 1 {
            self.err(&packs[1].name.1, "a function can have only one pack of types (`<Args...>`)");
            return false;
        }
        let Some(pack) = packs.first() else {
            let (_, p) = pack_params[0];
            self.err(&p.ty.1, format!("`{}...` takes any number of values only with a pack of types declared after the name of the function", p.ty.0))
                .help(format!("e.g. `void fn {name}<Args...>(Args... {})`", p.name.0));
            return false;
        };
        let pname = pack.name.0.clone();
        let Some(&(i, p)) = pack_params.first() else {
            self.err(&pack.name.1, format!("the pack `{pname}...` needs a parameter that takes the values: `{pname}... args` as the last parameter"));
            return false;
        };
        if pack_params.len() > 1 || i + 1 != f.params.len() {
            let at = if pack_params.len() > 1 { &pack_params[1].1.name.1 } else { &p.name.1 };
            self.err(at, "the values of a pack (`Args... args`) must be the last parameter, and there can be only one");
            return false;
        }
        if !matches!(&p.ty.0, TypeExpr::Named { name, .. } if *name == pname) {
            self.err(&p.ty.1, format!("the type of `{}...` must be the pack `{pname}` itself", p.name.0))
                .help(format!("write `{pname}... {}`", p.name.0));
            return false;
        }
        if p.mode == Mode::Own {
            self.err(p.mode_span.as_ref().unwrap_or(&p.ty.1), "`own` packs are not supported yet")
                .help(format!("take them as read borrows (`{pname}... {}`) or for changing (`mut {pname}... {}`)", p.name.0, p.name.0));
            return false;
        }
        let others = f.params.iter().filter(|q| !q.pack).map(|q| &q.ty).chain(std::iter::once(&f.ret));
        for t in others {
            if crate::checker::generics::type_mentions(&t.0, &pname) {
                self.err(&t.1, format!("`{pname}` stands for many types, so only `{pname}... {}` can use it", p.name.0));
                return false;
            }
        }
        self.fn_packs.insert(key.to_string(), i);
        true
    }

    fn fn_value_type(params: &[Ty], ret: Ty) -> Ty {
        if ret.is_unknown() || params.iter().any(|p| p.is_unknown()) {
            Ty::unknown()
        } else {
            Ty::value(intern_fn(params.to_vec(), ret))
        }
    }

    fn collect_signatures(&mut self, program: &Program) {
        for f in &program.funcs {
            let (name, span) = &f.name;
            if name == "panic" || name == "Ok" || name == "Err" {
                self.err(span, format!("`{name}` is built into Flint and cannot be redefined"));
                continue;
            }
            if Type::from_name(name).is_some() {
                self.err(span, format!("`{name}` is a built-in type and cannot be used as a function name"));
                continue;
            }
            if let Some(kind) = self.type_kind(name) {
                self.err(span, format!("`{name}` is the name of {kind} and cannot be used as a function name"))
                    .help("use a different name for the function");
                continue;
            }
            if self.sigs.contains_key(name) {
                self.err(span, format!("function `{name}` is defined more than once"));
                continue;
            }
            if f.generics.is_empty() {
                if let Some(w) = f.wheres.first() {
                    self.err(&w.param.1, format!("function `{name}` has no type parameters, so it cannot have `where`"))
                        .help(format!("declare them after the name: `fn {name}<{}>(...)`", w.param.0));
                }
            }
            if !self.check_pack_decl(f, name) {
                continue;
            }
            let generic = if f.generics.is_empty() {
                None
            } else {
                let (gparams, scope) = self.make_generic_params(&f.generics, &f.wheres, &[], "function");
                self.generic_scope.push(scope.clone());
                Some((gparams, scope))
            };
            let (params, ret) = self.resolve_signature(f);
            self.check_const_params(f, name, &params);
            if let Some((gparams, scope)) = generic {
                self.generic_scope.pop();
                // `&'static N fn get()`: a borrow of a `static` (Rust's `&'static N`).
            let static_ret = self.lives_static(&f.ret);
            if ret.is_ref() && !static_ret && !params.iter().any(|p| p.is_ref() || carries_borrow(p.base)) && !(ret.base == Type::Str && ret.reference == RefKind::Shared) {
                    self.err(&f.ret.1, format!("`{}` fn returns a borrow, but the function has nothing borrowed", ret.base))
                        .label("without `own` the result is borrowed from a parameter")
                        .help(if ret.is_copy() {
                        format!("remove `mut` to return a copy: `{} fn {}(...)`; `mut {} fn` returns the place of a number in a `mut` parameter", ret.base, f.name.0, ret.base)
                    } else {
                        format!("write `own {} fn {}(...)` to return a new value, or `&'static {} fn` to return a borrow of a `static`", ret.base, f.name.0, ret.base)
                    });
                }
                // Not usable as a value; the entry lets other checks see a function here.
                self.fn_types.insert(name.clone(), Ty::unknown());
                self.generic_fns.insert(
                    name.clone(),
                    GenericFn { params: gparams, scope, sig: params.clone(), ret },
                );
                self.sigs.insert(name.clone(), FuncSig { params, ret });
                continue;
            }
            // `&'static N fn get()`: a borrow of a `static` (Rust's `&'static N`).
            let static_ret = self.lives_static(&f.ret);
            if ret.is_ref() && !static_ret && !params.iter().any(|p| p.is_ref() || carries_borrow(p.base)) && !(ret.base == Type::Str && ret.reference == RefKind::Shared) {
                self.err(&f.ret.1, format!("`{}` fn returns a borrow, but the function has nothing borrowed", ret.base))
                    .label("without `own` the result is borrowed from a parameter")
                    .help(if ret.is_copy() {
                        format!("remove `mut` to return a copy: `{} fn {}(...)`; `mut {} fn` returns the place of a number in a `mut` parameter", ret.base, f.name.0, ret.base)
                    } else {
                        format!("write `own {} fn {}(...)` to return a new value, or `&'static {} fn` to return a borrow of a `static`", ret.base, f.name.0, ret.base)
                    });
            }
            let value_ty = if f.c_export && !ret.is_unknown() && !params.iter().any(|p| p.is_unknown()) {
                // `extern "C" i32 fn onTick(i32 n) { ... }`: as a value it is a C function.
                Ty::value(intern_fn_abi(params.clone(), ret, true))
            } else {
                Self::fn_value_type(&params, ret)
            };
            self.fn_types.insert(name.clone(), value_ty);
            self.sigs.insert(name.clone(), FuncSig { params, ret });
        }

        let no_std = crate::modules::NO_STD.load(std::sync::atomic::Ordering::Relaxed);
        let no_main = crate::modules::NO_MAIN.load(std::sync::atomic::Ordering::Relaxed);
        let handlers: Vec<&Func> = program.funcs.iter().filter(|f| f.panic_handler).collect();
        for h in &handlers {
            if !no_std {
                self.err(&h.name.1, "`#[panicHandler]` is only for `#![noStd]` programs; with the standard library a panic prints its message and stops the program")
                    .help("remove `#[panicHandler]`, or write `#![noStd]` at the start of the main file");
            }
            let ok = matches!(&h.ret.0, TypeExpr::Named { name, .. } if name == "void")
                && h.params.len() == 1
                && h.params[0].mode == Mode::Read
                && matches!(&h.params[0].ty.0, TypeExpr::Named { name, .. } if name == "std::core::PanicInfo" || name == "PanicInfo");
            if !ok {
                self.err(&h.name.1, "a panic handler is written `void fn name(PanicInfo info)`")
                    .help("it gets the message and the place of the panic in `info`");
            }
        }
        if handlers.len() > 1 {
            self.err(&handlers[1].name.1, format!("the program already has a panic handler: `{}`", handlers[0].name.0));
        }
        if no_std && handlers.is_empty() {
            self.err(&(0..0), "a `#![noStd]` program needs a panic handler: the function called when the program panics")
                .help("add `#[panicHandler] void fn onPanic(PanicInfo info) { while (true) { } }`");
        }
        if no_std && !no_main {
            self.err(&(0..0), "a `#![noStd]` program needs `#![noMain]`: without the C runtime nothing calls `main`")
                .help("add `#![noMain]` and export the entry point the chip calls, e.g. `#[unsafe(export)] extern \"C\" void fn app_main() { ... }`");
        }
        match program.funcs.iter().find(|f| f.name.0 == "main") {
            _ if no_main => {}
            None if self.vis.library => {}
            None => {
                self.err(&(0..0), "no `main` function found")
                    .help("add `void fn main() { ... }`");
            }
            Some(main) => {
                if !main.generics.is_empty() {
                    self.err(&main.name.1, "`main` cannot have type parameters")
                        .help("declare it as `void fn main()` or `i32 fn main()`");
                } else if !main.params.is_empty() {
                    self.err(&main.name.1, "`main` must not have parameters")
                        .help("declare it as `void fn main()` or `i32 fn main()`");
                } else if main.contracts.req.iter().any(|c| !matches!(c.0, Expr::Bool(true))) {
                    self.err(&main.contracts.req[0].1, "`main` cannot ask for anything in `req`: nothing in the program calls it")
                        .help("only `req true` is possible: it says that the body is proven");
                } else if main.is_unsafe {
                    self.err(&main.name.1, "`main` cannot be `unsafe`")
                        .help("write `unsafe { ... }` around the code inside it that needs it");
                }
            }
        }
    }

    /// Whether the result of `main` can end the program (it has `Termination`).
    fn check_main_result(&mut self, program: &Program, of: &str) -> bool {
        let Some(main) = program.funcs.iter().find(|f| f.name.0 == of) else { return false };
        let Some(ret) = self.sigs.get(of).map(|s| s.ret) else { return false };
        if ret.is_unknown() {
            return false;
        }
        if ret.reference == RefKind::None && crate::types::implements(ret.base, TERMINATION) {
            return true;
        }
        if main.test.is_some() {
            self.err(&main.ret.1, format!("a test cannot return `{ret}`: it does not say whether the test passed"))
                .help("use `void fn`, or `own Result<void, E> fn` with a printable `E` (an `Err` is a failed test)");
            return false;
        }
        let e = self.err(&main.ret.1, format!("`main` cannot return `{ret}`: it does not say how the program ends"));
        if let Type::Result(id) = ret.base {
            let (ok, err) = result_types(id);
            if !crate::types::implements(ok, TERMINATION) {
                e.help(format!("a `Result` from `main` holds nothing (`Result<void, {err}>`), an exit code (`Result<i32, {err}>`) or a type with `impl Termination`"));
            } else {
                e.help(format!("the error is printed when `main` ends with it, so `{err}` needs `impl Printable`"));
            }
        } else {
            e.help("use `void fn main()`, `i32 fn main()` (an exit code, 0 = success), `own Result<void, E> fn main()`, or give your own type `impl Termination { i32 fn report(own this) { ... } }`");
        }
        false
    }

    fn collect_methods(&mut self, program: &Program) {
        for (i, imp) in program.impls.iter().enumerate() {
            let target = &imp.target.0;
            let Some(Some(info)) = self.impl_infos.get(i).cloned() else {
                continue;
            };
            let sid = info.template;
            let generic = !info.params.is_empty();
            self.generic_scope.push(info.scope.clone());
            for m in &imp.methods {
                let (name, span) = &m.func.name;
                // `own Result<File, Error> fn open<P>(P path) where P : AsRef<Path>`:
                // type parameters of the method itself, with its own `where`.
                let mut own_generics = if m.func.generics.is_empty() {
                    None
                } else {
                    self.outer_pending.clear();
                    let (gparams, scope) = self.make_generic_params(&m.func.generics, &m.func.wheres, &[], "method");
                    let outer = std::mem::take(&mut self.outer_pending);
                    if !outer.is_empty() {
                        self.method_outer.insert((sid, name.clone()), outer);
                    }
                    Some((gparams, scope))
                };
                // `impl<K, V, Q> Index<Q> for HashMap<K, V>`: `Q` is a type parameter of every method.
                if !info.extra.is_empty() {
                    let (mut gp, mut sc) = own_generics.take().unwrap_or_default();
                    let mut all = info.extra.clone();
                    all.append(&mut gp);
                    sc.extend(info.extra_scope.clone());
                    own_generics = Some((all, sc));
                    if !info.extra_outer.is_empty() {
                        self.method_outer.entry((sid, name.clone())).or_default().extend(info.extra_outer.clone());
                    }
                }
                if let (None, Some(w)) = (&own_generics, m.func.wheres.first()) {
                    self.err(&w.param.1, "`where` belongs after the header of the `impl`, not after a method")
                        .help(format!("write `impl<...> {target}<...> where {} : ... {{ ... }}`", w.param.0));
                }
                if BUILTIN_METHODS.contains(&name.as_str()) && imp.trait_name.as_ref().map(|t| t.0.as_str()) != Some("std::core::Clone") {
                    self.err(span, format!("`{name}` is a built-in method of every type and cannot be redefined"))
                        .help("choose a different name; how a type is copied says `impl Clone for ...`");
                    continue;
                }
                // Two traits may not give one tuple type a method of the same name, as for other types.
                if let Type::Tuple(_) | Type::Result(_) = info.self_ty {
                    let same = self.methods.keys().filter(|(k, n)| n == name && *k != sid).filter_map(|k| self.method_impl.get(k));
                    let other = same.filter_map(|&j| self.impl_infos[j].as_ref()).find(|o| matches!(o.self_ty, Type::Tuple(_) | Type::Result(_)) && crate::types::types_overlap(&[o.self_ty], &[info.self_ty]));
                    if let Some(o) = other.map(|o| o.owner.clone()) {
                        self.err(span, format!("`{o}` already has a method `{name}`, and `{target}` fits the same type"))
                            .help("a type cannot have two methods of the same name; rename one of them");
                        continue;
                    }
                }
                if self.methods.contains_key(&(sid, name.clone())) {
                    if sid == crate::types::BLANKET_KEY {
                        let tr = self.blanket_methods.get(name).map(|b| b.0.clone()).unwrap_or_default();
                        self.err(span, format!("the blanket impl of `{tr}` (`impl<{target}> ... for {target}`) already has a method `{name}`"))
                            .help(format!("two blanket impls cannot have a method of the same name yet; name the type parameter differently (`impl<U> ... for U`) or rename the method"));
                    } else {
                        self.err(span, format!("`{target}` already has a method `{name}`"));
                    }
                    continue;
                }
                if let Type::Enum(eid) = info.self_ty {
                    if self.enums[&eid].variants.iter().any(|v| v.name == *name) || name == "from" {
                        let what = if name == "from" { "the built-in function `from`".to_string() } else { format!("a variant `{name}`") };
                        self.err(span, format!("`{target}` already has {what}"))
                            .help(format!("a function and a variant cannot have the same name: `{target}::{name}` would mean both"));
                        continue;
                    }
                }
                if matches!(info.self_ty, Type::Struct(_)) && self.field_ty(sid, name).is_some() {
                    self.err(span, format!("`{target}` already has a field `{name}`"))
                        .help("a method and a field cannot have the same name");
                    continue;
                }
                if let Some((_, scope)) = &own_generics {
                    self.generic_scope.push(scope.clone());
                }
                let mkey = format!("{target}::{name}");
                if !self.check_pack_decl(&m.func, &mkey) {
                    if own_generics.is_some() {
                        self.generic_scope.pop();
                    }
                    continue;
                }
                let (params, ret) = self.resolve_signature(&m.func);
                self.check_const_params(&m.func, &mkey, &params);
                if own_generics.is_some() {
                    self.generic_scope.pop();
                }
                let receiver = m.receiver.as_ref().map(|r| r.0);
                // `&'a mut V fn intoMut(own this)`: the result borrows what `this`
                // keeps for its lifetime `'a`, not `this` itself.
                let keeps = receiver == Some(Mode::Own) && carries_borrow(info.self_ty) && !self.lts_of(&m.func.ret).is_empty();
                let lends = params.iter().any(|p| p.is_ref())
                    || matches!(receiver, Some(Mode::Read | Mode::Mut))
                    || keeps;
                if ret.is_ref() && !lends {
                    self.err(&m.func.ret.1, "without `own` a method returns a borrow, so it needs `this` or a borrowed parameter")
                        .help(format!("write `own {} fn {}(...)` to return a new value", ret.base, name));
                }
                if receiver.is_none() {
                    // A function of a generic struct needs its type arguments: it is not a plain value.
                    // (Of an enum it is reached as `Shape::name`; the parser sees a variant.)
                    let t = if generic || own_generics.is_some() { Ty::unknown() } else { Self::fn_value_type(&params, ret) };
                    self.fn_types.insert(format!("{target}::{name}"), t);
                } else if generic {
                    // The values of number parameters come from the lengths of `this`'s fields.
                    let g = self.generic_structs.get(target).cloned();
                    if let Some(g) = g {
                        // The other numbers and the `Enum` types are kept after the fields.
                        let nfields = self.structs[&g.template].fields.len();
                        let kept = Self::kept_params(&g);
                        let consts: Vec<(String, usize)> = info
                            .params
                            .iter()
                            .zip(&g.params)
                            .filter_map(|((iname, _), (_, sp))| {
                                let field = match sp {
                                    GP::Const(c) => g.const_fields.iter().find(|(c2, _)| c2 == c).map(|(_, f)| *f),
                                    GP::Type(_) => None,
                                };
                                let at = field.or_else(|| kept.iter().position(|k| k == sp).map(|k| nfields + k))?;
                                Some((iname.clone(), at))
                            })
                            .collect();
                        if !consts.is_empty() {
                            self.method_consts.insert(format!("{target}::{name}"), consts);
                        }
                    }
                }
                if let Some(g) = own_generics {
                    self.method_generics.insert((sid, name.clone()), g);
                }
                self.method_impl.insert((sid, name.clone()), i);
                if sid == crate::types::BLANKET_KEY {
                    let tr = imp.trait_name.as_ref().map(|t| t.0.clone()).unwrap_or_default();
                    self.blanket_methods.insert(name.clone(), (tr, target.clone()));
                }
                self.methods.insert(
                    (sid, name.clone()),
                    MethodSig {
                        receiver,
                        params,
                        ret,
                    },
                );
            }
            self.generic_scope.pop();
        }
    }

    /// Whether C understands `t`: numbers (not 128 bit), `bool`, pointers to
    /// such types, to `void` or to `extern "C"` structs; `inside` (a field, a
    /// pointer target) also allows `extern "C"` structs and fixed arrays.
    fn c_type(&self, t: Type, inside: bool) -> bool {
        match t {
            Type::I128 | Type::U128 => false,
            t if t.is_int() || t.is_float() || t == Type::Bool => true,
            Type::Ptr(id) => {
                let (e, _) = crate::types::ptr_info(id);
                e == Type::Void || self.c_type(e, true)
            }
            Type::Struct(id) => inside && self.struct_names.get(&id).is_some_and(|n| self.c_structs.contains(n)),
            Type::Array(id) => inside && self.c_type(crate::types::array_info(id).0, true),
            // `extern "C" i32 fn(i32)`: a C function pointer (e.g. a callback).
            Type::Func(id) => crate::types::fn_is_c(id),
            _ => false,
        }
    }

    /// Fields of `extern "C"` structs must be types C knows.
    fn check_c_structs(&mut self, program: &Program) {
        for s in program.structs.iter().filter(|s| s.c_layout) {
            let kind = if s.union { "union" } else { "struct" };
            if let Some(g) = s.generics.first() {
                self.err(&g.name.1, format!("an `extern \"C\"` {kind} cannot have type parameters"));
                continue;
            }
            let Some(&id) = self.struct_ids.get(&s.name.0) else { continue };
            let fields = self.structs[&id].fields.clone();
            for (f, (_, t)) in s.fields.iter().zip(fields) {
                if !t.is_unknown() && !self.c_type(t.base, true) {
                    self.err(&f.ty.1, format!("field `{}` of the `extern \"C\"` {kind} `{}` has type `{t}`, which C does not know", f.name.0, s.name.0))
                        .help("use numbers, `bool`, pointers, fixed arrays and other `extern \"C\"` structs and unions");
                }
            }
        }
    }

    /// `extern "C" i32 fn abs(i32 x);`: the parameters and the result must be
    /// types C knows; arguments are passed by value.
    fn check_c_func(&mut self, f: &Func) {
        let Some(sig) = self.sigs.get(&f.name.0) else { return };
        let (params, ret) = (sig.params.clone(), sig.ret);
        if let Some(g) = f.generics.first() {
            self.err(&g.name.1, "a C function cannot have type parameters");
        }
        // The standard library's own runtime functions (`flint_*` in the C runtime and
        // the interpreter) may also take `string`: C gets `const char *p, int64_t n`.
        let in_std = f.name.0.starts_with("std::") && !f.c_export;
        for (p, t) in f.params.iter().zip(params) {
            if in_std && p.mode == Mode::Read && t.base == Type::Str {
                continue;
            }
            if p.mode != Mode::Read {
                self.err(p.mode_span.as_ref().unwrap_or(&p.ty.1), "a C function takes its arguments by value, so `mut`/`own` cannot be used")
                    .help(format!("pass a pointer instead (`*mut i32 {}`) and call it with `&mut x`", p.name.0));
            } else if !t.is_unknown() && !self.c_type(t.base, false) {
                let help = if matches!(t.base, Type::Struct(_) | Type::Array(_)) {
                    format!("pass a pointer: `*const {t} {}` (structs must be `extern \"C\" struct`)", p.name.0)
                } else if self.is_text(t.base) {
                    "pass C text as `*const u8`: `s.cText()` of a `String` gives it".to_string()
                } else {
                    "use numbers, `bool` or pointers".to_string()
                };
                self.err(&p.ty.1, format!("C does not know the type `{t}`")).help(help);
            }
        }
        if !ret.is_unknown() && ret.base != Type::Void && !self.c_type(ret.base, false) {
            self.err(&f.ret.1, format!("a C function cannot return `{ret}`")).help("return numbers, `bool`, pointers or `void`");
        }
    }

    /// `#[unsafe(export)]` functions and statics: C sees `name`, so it must be unique
    /// in the whole program (two modules exporting `init` would clash in the linker).
    fn check_exports(&mut self, program: &Program) {
        let mut seen: HashMap<String, String> = HashMap::default();
        let names = program.funcs.iter().filter(|f| f.export).map(|f| &f.name).chain(program.globals.iter().filter(|g| g.export).map(|g| &g.name));
        for name in names {
            let c = crate::same_names::short(&name.0);
            if c == "main" {
                self.err(&name.1, "`main` cannot be exported: the native program already gives C its `main`")
                    .help("use another name, e.g. `app_main`");
            } else if let Some(other) = seen.get(&c) {
                let other = other.clone();
                self.err(&name.1, format!("the C name `{c}` is already exported by `{other}`"))
                    .help("C has one name space for all exported names; rename one of them");
            } else {
                seen.insert(c, name.0.clone());
            }
        }
    }

    fn check_func(&mut self, f: &Func) {
        if self.in_part && !const_lens::runs_in_part(f, None) {
            return;
        }
        if f.c_abi {
            return self.check_c_func(f);
        }
        if f.c_export {
            // A Flint function C can call: C's rules for the signature, Flint's for the body.
            self.check_c_func(f);
        }
        if f.intrinsic {
            let in_std = self.vis.item_module.get(&f.name.0).is_some_and(|m| m == "std" || m.starts_with("std::"));
            if !in_std {
                self.err(&f.name.1, "`extern` functions without `\"C\"` are provided by the compiler, only in the standard library")
                    .help("write the body in Flint, or declare a C function with `extern \"C\"`");
            }
            return;
        }
        let Some(sig) = self.sigs.get(&f.name.0) else {
            return;
        };
        let params = sig.params.clone();
        let ret = sig.ret;
        self.cur_fn = f.name.0.clone();
        let scope = self.generic_fns.get(&f.name.0).map(|g| g.scope.clone());
        if let Some(scope) = &scope {
            self.generic_scope.push(scope.clone());
        }
        self.const_ctx = f.is_const.then_some("a `const fn`");
        self.run_body(f, None, params, ret);
        self.const_ctx = None;
        if scope.is_some() {
            self.generic_scope.pop();
        }
    }

    fn check_impl(&mut self, imp: &ImplBlock, i: usize) {
        let Some(Some(info)) = self.impl_infos.get(i).cloned() else {
            return;
        };
        self.generic_scope.push(info.scope.clone());
        self.self_lts = self.impl_lts(imp);
        self.scope_lts = imp.trait_lts.iter().chain(&imp.target_lts).map(|l| l.0.clone()).collect();
        for m in &imp.methods {
            if self.in_part && !const_lens::runs_in_part(&m.func, imp.trait_name.as_ref().map(|t| t.0.as_str())) {
                continue;
            }
            // Generic code calls the method of the trait without `unsafe`.
            if let Some(tr) = &imp.trait_name {
                let base = crate::ast::base_method_name(&m.func.name.0).to_string();
                if m.func.is_unsafe && self.traits.get(&tr.0).is_some_and(|t| t.methods.iter().any(|(n, _)| *n == base)) && !self.unsafe_fns.contains(&format!("{}::{base}", tr.0)) {
                    self.err(&m.func.name.1, format!("method `{base}` cannot be `unsafe`: it is not `unsafe` in trait `{}`", tr.0))
                        .help("code that knows only the trait would call it without `unsafe`; remove `unsafe`, or mark the method in the trait too");
                }
            }
            if m.is_extern {
                self.err(&m.func.name.1, "a method cannot be `extern`")
                    .help("write the method body in Flint: `{ ... }`; it can call an `extern \"C\"` function");
                continue;
            }
            if !m.has_body {
                self.err(&m.func.name.1, format!("method `{}` needs a body", m.func.name.0))
                    .help("write its body in `{ ... }`");
                continue;
            }
            let key = (info.template, m.func.name.0.clone());
            if self.method_impl.get(&key) != Some(&i) {
                continue;
            }
            let Some(sig) = self.methods.get(&key) else {
                continue;
            };
            let params = sig.params.clone();
            let ret = sig.ret;
            self.cur_fn = format!("{}::{}", imp.target.0, m.func.name.0);
            let this = m
                .receiver
                .as_ref()
                .map(|(mode, span)| (*mode, info.self_ty, span.clone()));
            self.const_ctx = m.func.is_const.then_some("a `const fn`");
            let own_scope = self.method_generics.get(&key).map(|g| g.1.clone());
            if let Some(scope) = &own_scope {
                self.generic_scope.push(scope.clone());
            }
            // `where K : Borrow<Q>` of this method: `K` has the trait in its body.
            let outer = self.method_outer.get(&key).cloned().unwrap_or_default();
            let mut saved = Vec::new();
            for (p, tr, args) in &outer {
                let old = crate::types::param_bounds(*p);
                let mut bounds = old.clone();
                for s in self.with_supers(tr) {
                    if !bounds.contains(&s) {
                        bounds.push(s);
                    }
                }
                crate::types::set_param_bounds(*p, bounds);
                let old_args = if args.is_empty() { None } else { self.bound_args.insert((*p, tr.clone()), args.clone()) };
                saved.push((*p, tr.clone(), old, old_args));
            }
            self.this_names = imp.generics.iter().map(|g| g.name.0.clone()).collect();
            self.ret_trait = imp.trait_name.as_ref().and_then(|t| self.trait_rets.get(&format!("{}::{}", t.0, crate::ast::base_method_name(&m.func.name.0))).cloned());
            self.ret_trait = self.ret_trait.take().map(|r| TraitRet { tie: r.tie.map(|t| self.tie_in_impl(imp, t)), ..r });
            self.run_body(&m.func, this, params, ret);
            for (p, tr, old, old_args) in saved.into_iter().rev() {
                crate::types::set_param_bounds(p, old);
                match old_args {
                    Some(a) => {
                        self.bound_args.insert((p, tr), a);
                    }
                    None => {
                        self.bound_args.remove(&(p, tr));
                    }
                }
            }
            if own_scope.is_some() {
                self.generic_scope.pop();
            }
            self.const_ctx = None;
        }
        self.generic_scope.pop();
    }

    /// Checks the body of a function, method or lambda in a fresh scope.
    fn run_body(&mut self, f: &Func, this: Option<(Mode, Type, Span)>, params: Vec<Ty>, ret: Ty) {
        if crate::complete::skips(&f.name.1) {
            return;
        }
        if f.contracts.checking {
            return self.run_contracts(f, this, params, ret);
        }
        self.live.clear();
        let live = live_block(&f.body, Live::default(), &mut self.live, None);
        live_block(&f.checks, live, &mut self.live, None);
        self.enter_globals();
        self.enter_captures();
        self.ret_ty = ret;
        let params_copy = params.clone();

        // Which parameters a returned borrow may come from (Rust's lifetime
        // elision): `this` when the method borrows it, else the only parameter
        // that lends something, else none (only text that lives for the whole program).
        let mut lenders: Vec<(u64, String)> = Vec::new();
        let mut this_lends = false;
        self.lt_slots.clear();
        if let Some((mode, sid, span)) = this.clone() {
            let ty = receiver_ty(mode, sid);
            self.this_amp = f.this_amp;
            let id = self.declare(&("this".to_string(), span), ty, mode == Mode::Own);
            self.vars[id].param = Some(mode);
            let lends = ty.is_ref() || carries_borrow(sid);
            self.vars[id].from_param = lends;
            self.vars[id].param_bits = 1;
            self.add_slots(1, sid, f.params.len());
            if lends {
                this_lends = true;
                lenders.push((1, "this".to_string()));
            }
        }
        self.pack_vars.clear();
        self.const_param_vars.clear();
        self.const_pack_items.clear();
        for (i, (p, ty)) in f.params.iter().zip(params).enumerate() {
            let id = self.declare(&p.name, ty, p.mode == Mode::Own || p.rebind);
            if p.pack {
                self.pack_vars.insert(id);
            }
            if p.const_span.is_some() {
                self.const_param_vars.insert(id);
            }
            self.vars[id].param = Some(p.mode);
            let bit = 1u64 << (i + 1).min(31);
            let lends = ty.is_ref() || carries_borrow(ty.base);
            self.vars[id].from_param = lends;
            self.vars[id].param_bits = bit;
            self.add_slots(bit, ty.base, f.params.len());
            if lends {
                lenders.push((bit, p.name.0.clone()));
            }
        }
        // (a result `V::Value` may hold what `own V visitor` holds, which its type says)
        let shared = if shows_borrow(ret.base) { 0 } else { Self::shared(f, &self.this_names) };
        // Several: tied to all of them (Rust with one `'a` on each).
        self.ret_source = self.contents_bits(shared) | if this_lends { 1 } else { lenders.iter().fold(0, |m, (b, _)| m | b) };
        self.ret_named = None;
        self.ret_use = None;
        let of_trait = self.ret_trait.take();
        let own_tie = self.signature_tie(f);
        if let (Some(t), Some(r)) = (&own_tie, &of_trait) {
            let more = (t.mask & !r.tie.as_ref().map_or(r.holds, |t| t.mask)) | (t.outer & !r.tie.as_ref().map_or(r.holds, |t| t.outer));
            if more != 0 && self.lt_reported.insert((f.ret.1.start, f.ret.1.end)) {
                let names: Vec<String> = f.params.iter().enumerate().filter(|(i, _)| more & (1u64 << (i + 1).min(31)) != 0).map(|(_, p)| format!("`{}`", p.name.0)).collect();
                self.err(&f.ret.1, format!("the trait does not say that the result of `{}` borrows from {}", r.name, names.join(", ")))
                    .help("write the same lifetimes in the trait, or return a new value: code that knows only the trait relies on its signature");
            }
        }
        // Lifetimes written in the signature say it instead (`string<'a> fn
        // pick(string<'a> text, string sep)`).
        if let Some(tie) = own_tie.or_else(|| of_trait.as_ref().and_then(|r| r.tie.clone())) {
            if let (true, Some((mode, sid, span))) = (tie.this_contents, &this) {
                // Like Rust: what `this` lends for changing can be handed out for
                // its whole lifetime only when `this` is given away.
                if let Some(lt) = tie.own_names().into_iter().find(|n| *mode != Mode::Own && self.mut_for(*sid, n, tie.own())) {
                    self.err(&f.ret.1, format!("the result cannot borrow for `'{lt}`: `this` keeps a borrow for changing, and `{}` only lends it", if *mode == Mode::Mut { "mut this" } else { "this" }))
                        .note(span.clone(), "lent here")
                        .help(format!("take `own this` (like Rust's `self`) to hand out the borrow, or remove `'{lt}` so the result borrows `this`"));
                }
            }
            self.ret_source = self.tie_source(&tie, &params_copy);
            self.ret_use = Some(self.lt_use(&f.ret));
            self.ret_named = Some(tie.names);
        } else if of_trait.is_none() && !this_lends && (ret.is_ref() || carries_borrow(ret.base)) && self.unclear_source(&lenders, shared) && self.lt_reported.insert((f.ret.1.start, f.ret.1.end)) {
            // Like Rust: with several borrowed parameters (or one that holds borrows
            // with several lifetimes) it is not clear which one the result borrows,
            // so the signature must say it.
            let names: Vec<String> = lenders.iter().map(|(_, n)| format!("`{n}`")).collect();
            let header = self.named_header(f, &|p| lenders.iter().any(|(_, n)| n == p), &|i| params_copy[i].is_ref());
            let msg = match &names[..] {
                [n] => format!("it is not clear which lifetime of {n} the result borrows for"),
                _ => format!("it is not clear which parameter the result borrows from: {}", names.join(", ")),
            };
            self.err(&f.ret.1, msg)
                .label("this result borrows")
                .help(format!("name it with a lifetime, like Rust: `{header}` – the same `'a` on the result and on the parameters it may borrow from"));
        }
        let signed = self.ret_named.is_some();
        self.ret_trait = of_trait.filter(|r| r.tie.is_none());
        if !signed && !ret.is_ref() && (self.ret_trait.is_some() || !shows_borrow(ret.base)) {
            // Code that knows only the trait counts on what its signature says.
            let holds = self.ret_trait.as_ref().map_or(self.ret_source & !CONTENTS_MASK, |r| r.holds);
            // Of a borrowed parameter only what it holds, not the parameter itself.
            let owned = |i: usize| match i {
                0 => matches!(this, Some((Mode::Own, ..))),
                i => f.params.get(i - 1).is_some_and(|p| p.mode == Mode::Own || !params_copy[i - 1].is_ref()),
            };
            let given = (0..32).filter(|&i| owned(i)).fold(0u64, |m, i| m | 1 << i);
            self.ret_source = (holds & given) | self.contents_bits(holds) | (self.ret_source & CONTENTS_MASK);
        }
        // What a borrowed parameter holds lives at least as long as the borrow.
        if !signed {
            self.ret_source |= self.contents_bits(self.ret_source);
        }
        if !self.captured.is_empty() {
            // A lambda may also return what the variables it uses lend.
            self.ret_source |= CLOSURE_BIT | CLOSURE_BIT << 32;
        }
        self.lenders = lenders;
        self.check_block(&f.checks);
        let returns = self.check_block(&f.body);
        if f.panic_handler && (!returns || block_has_return(&f.body)) {
            self.err(&f.name.1, "a panic handler must never return: the program cannot go on after a panic")
                .help("end it with a loop that never ends, e.g. `while (true) { }`, and do not use `return`");
        }
        if ret.base != Type::Void && !ret.is_unknown() && !returns {
            let what = if f.name.0 == "<lambda>" {
                "this lambda".to_string()
            } else {
                format!("function `{}`", f.name.0)
            };
            self.err(
                &f.name.1,
                format!("{what} must return a value of type `{ret}` on every path"),
            )
            .help("add a `return` statement at the end of the function");
        }
    }

    /// Whether a result without a lifetime could borrow for several of the caller's lifetimes.
    fn unclear_source(&self, lenders: &[(u64, String)], shared: u64) -> bool {
        let own: Vec<&(u64, String)> = lenders.iter().filter(|(b, _)| shared & b == 0).collect();
        own.len() > 1 || own.iter().any(|(b, _)| self.contents_bits(*b).count_ones() > 1)
    }

    fn lookup(&self, name: &str) -> Option<usize> {
        self.note_scope(name);
        self.scopes.iter().rev().find_map(|s| s.get(name).copied())
    }

    /// What kind of type `name` names (struct, enum, trait, type parameter),
    /// so that `Name::x` always means the type and never a variable.
    fn type_kind(&self, name: &str) -> Option<&'static str> {
        if self.struct_ids.contains_key(name) || self.generic_structs.contains_key(name) {
            Some("a struct")
        } else if self.enum_ids.contains_key(name) {
            Some("an enum")
        } else if self.traits.contains_key(name) {
            Some("a trait")
        } else if self.find_gscope(name).is_some() {
            Some("a type parameter")
        } else if self.aliases.contains_key(name) {
            Some("a type alias")
        } else {
            None
        }
    }

    /// A function of the main file is not visible in other modules, so their
    /// variables may use its name.
    fn main_fn_hidden(&self, name: &str, span: &Span) -> bool {
        !name.contains("::") && self.vis.module_at(span.start).is_some_and(|(m, _)| !m.is_empty())
    }

    fn declare(&mut self, (name, span): &Spanned<String>, ty: Ty, mutable: bool) -> usize {
        if Type::from_name(name).is_some() {
            self.err(span, format!("`{name}` is a built-in type and cannot be used as a variable name"))
                .help("use a different name for the variable");
        } else if let Some(kind) = self.type_kind(name) {
            self.err(span, format!("`{name}` is the name of {kind} and cannot be used as a variable name"))
                .help("use a different name for the variable");
        } else if name == "Some" || name == "None" {
            self.err(span, format!("`{name}` is a case of the built-in `Option` and cannot be used as a variable name"))
                .help("use a different name for the variable");
        } else if name == "panic" || (self.fn_types.contains_key(name) && !self.main_fn_hidden(name, span)) {
            self.err(span, format!("`{name}` is already the name of a function"))
                .help("use a different name for the variable");
        } else if let Some(&g) = self.global_ids.get(name).filter(|_| !self.main_fn_hidden(name, span)) {
            // (A global of the main file is not seen in other modules.)
            let first = self.globals[g].decl.clone();
            self.err(span, format!("`{name}` is already the name of a global variable"))
                .note(first, "the global is declared here")
                .help("a local variable cannot hide a global one; use a different name");
        } else if let Some(existing) = self.lookup(name).filter(|&v| self.vars[v].global.is_none() || !self.main_fn_hidden(name, span)) {
            let first = self.vars[existing].decl.clone();
            self.err(span, format!("variable `{name}` is already declared"))
                .note(first, "first declared here")
                .help("shadowing is not allowed (yet); use a different name");
        }
        if crate::defs::enabled() {
            crate::defs::record_type(span, ty.to_string());
        }
        let id = self.vars.len();
        if self.expr_types.vars.insert((span.start, span.end), ty).is_some_and(|t| t.base != ty.base) {
            // The body of a loop over a pack: another type every time.
            self.expr_types.vars.insert((span.start, span.end), Ty::unknown());
        }
        self.vars.push(Var {
            name: name.clone(),
            ty,
            mutable,
            decl: span.clone(),
            param: None,
            from_param: false,
            param_bits: 0,
            param_marks: Vec::new(),
            for_init: false,
            loop_var: false,
            global: None,
            deferred: false,
            lit: false,
        });
        self.states.push(VarState::Ok);
        self.scopes.last_mut().unwrap().insert(name.clone(), id);
        id
    }

    // ----- ownership and borrow state -------------------------------------

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            states: self.states.clone(),
            loans: self.loans.clone(),
            kinds: self.vars.iter().map(|v| v.ty.reference).collect(),
        }
    }

    fn restore(&mut self, snap: &Snapshot) {
        self.states[..snap.states.len()].clone_from_slice(&snap.states);
        self.loans = snap.loans.clone();
        for (v, k) in self.vars.iter_mut().zip(&snap.kinds) {
            v.ty.reference = *k;
        }
    }

    /// Combines the current state with another possible state (e.g. the other branch).
    fn merge_with(&mut self, other: &Snapshot) {
        for (i, o) in other.states.iter().enumerate() {
            if i < self.states.len() {
                self.states[i] = merge(&self.states[i], o);
            }
        }
        for (v, k) in self.vars.iter_mut().zip(&other.kinds) {
            v.ty.reference = merge_kind(v.ty.reference, *k);
        }
        for l in &other.loans {
            if !self.loans.iter().any(|x| x.id == l.id) {
                self.loans.push(l.clone());
            }
        }
    }

    fn differs_from(&self, snap: &Snapshot) -> bool {
        if self.states[..snap.states.len()] != snap.states[..] {
            return true;
        }
        if self.vars.iter().zip(&snap.kinds).any(|(v, k)| v.ty.reference != *k) {
            return true;
        }
        let now: HashSet<usize> = self.loans.iter().map(|l| l.id).collect();
        let old: HashSet<usize> = snap.loans.iter().map(|l| l.id).collect();
        now != old
    }

    /// Ends borrows whose holder is never used again. The clean-up of a holder
    /// with `Drop` is a use too (at the end of its block).
    fn expire_loans(&mut self, span: &Span) {
        let Some(live) = self.live.get(&(span.start, span.end)) else {
            return;
        };
        let vars = &self.vars;
        let keep: HashSet<usize> = self
            .loans
            .iter()
            .filter(|l| match l.holder {
                None => true,
                Some(h) => live.contains(&vars[h].name) || self.drop_uses(l),
            })
            .map(|l| l.id)
            .collect();
        self.loans.retain(|l| keep.contains(&l.id));
    }

    fn add_loan(&mut self, target: usize, part: Vec<String>, mutable: bool, holder: Option<usize>, span: Span, reborrow: bool, lt: lifetimes::Lt) {
        let id = self.next_loan;
        self.next_loan += 1;
        let dropped = holder.is_some_and(|h| !self.vars[h].ty.is_ref() && self.drop_reads(self.vars[h].ty.base));
        self.loans.push(Loan {
            id,
            dropped,
            target,
            part,
            mutable,
            holder,
            span,
            reborrow,
            lt,
        });
    }

    /// Stores the origins of a borrow in variable `holder`.
    fn hold(&mut self, holder: usize, origins: Vec<Origin>) {
        for o in origins {
            match o {
                // (`r = &mut *r;` does not keep `r` from being used.)
                Origin::Local { target, reborrow: true, .. } if target == holder => {}
                Origin::Local {
                    target,
                    part,
                    mutable,
                    span,
                    reborrow,
                    lt,
                } => self.add_loan(target, part, mutable, Some(holder), span, reborrow, lt),
                Origin::Param(bits, lt) => {
                    self.vars[holder].from_param = true;
                    self.vars[holder].param_bits |= bits;
                    if lt.is_some() && !self.vars[holder].param_marks.contains(&(bits, lt)) {
                        self.vars[holder].param_marks.push((bits, lt));
                    } else if lt.is_none() {
                        // (known before, not known now)
                        self.vars[holder].param_marks.retain(|(b, _)| b & bits == 0);
                    }
                }
                Origin::Temp(span) => self.temp_kept(&span, &format!("`{}`", self.vars[holder].name)),
            }
        }
    }

    /// Lends the origins for the duration of a call (no holder).
    fn lend_temporarily(&mut self, origins: &[Origin]) {
        for o in origins {
            if let Origin::Local {
                target,
                part,
                mutable,
                span,
                ..
            } = o
            {
                self.add_loan(*target, part.clone(), *mutable, None, span.clone(), false, None);
            }
        }
    }

    /// A literal that makes a new value: its kind and a short text of it
    /// (`Player { ... }`, `[...]`, `Some(...)`). `None` for other expressions.
    fn literal_kind(&self, e: &Expr) -> Option<(&'static str, String)> {
        match e {
            Expr::StructLit { name, .. } => Some(("struct literal", format!("{} {{ ... }}", name.0))),
            Expr::Array(_) | Expr::ArrayRepeat { .. } => Some(("array literal", "[...]".to_string())),
            Expr::Tuple(_) => Some(("tuple literal", "(...)".to_string())),
            Expr::Variant { ty, variant, args, .. } if !self.is_enum_fn(ty, variant) && variant.0 != "from" => {
                let enum_name = if ty.0 == "Option" { String::new() } else { format!("{}::", ty.0) };
                match args {
                    VariantArgs::Tuple(..) => Some(("enum value", format!("{enum_name}{}(...)", variant.0))),
                    VariantArgs::Named(_) => Some(("enum value", format!("{enum_name}{} {{ ... }}", variant.0))),
                    // A variant without data holds nothing that could be owned (`None`).
                    VariantArgs::None => None,
                }
            }
            Expr::Call(callee, _) if self.is_result_ctor(callee) => match &callee.0 {
                Expr::Var(n) => Some(("`Result` value", format!("{n}(...)"))),
                _ => None,
            },
            _ => None,
        }
    }

    /// Marks `value` as the value that gets an owner here (see `own_lit_site`).
    fn own_site(&mut self, value: &Spanned<Expr>) {
        self.own_lit_site = Some((value.1.start, value.1.end));
        self.own_lit_ty = None;
    }

    /// After checking the value of an owner site: a literal of a move type
    /// written without `own`. `line` shows the fixed code, with `{}` for the value.
    fn literal_own_check(&mut self, value: &Spanned<Expr>, line: &str) {
        self.own_lit_site = None;
        let Some(t) = self.own_lit_ty.take() else { return };
        if t.is_unknown() || t.is_copy() || t.is_ref() || t.base == Type::Void {
            return;
        }
        let Some((kind, text)) = self.literal_kind(&value.0) else { return };
        self.err(&value.1, format!("this {kind} makes a new `{}`, which gets an owner here, so it must be marked `own`", t.base))
            .label("ownership is given here")
            .help(format!("write `{}`", line.replace("{}", &format!("own {text}"))));
    }

    /// A borrow of a temporary value would be kept past the end of its statement.
    fn temp_kept(&mut self, temp: &Span, holder: &str) {
        self.err(temp, "this temporary value ends at the end of the statement, but a borrow of it is kept")
            .label(format!("borrowed by {holder}"))
            .help("store the value in a variable first, e.g. `v := own ...;`, and call the method on `v`");
    }

    /// What a value that may hold borrowed text (`carries_borrow`) borrows:
    /// found from the expression after it was checked. Text written in the
    /// program borrows nothing; a variable gives what it holds; a call gives
    /// what its result borrows (recorded by `call`); anything else gives what
    /// its parts borrow.
    fn carried(&self, e: &Spanned<Expr>) -> Vec<Origin> {
        let mut out = Vec::new();
        self.carried_into(e, &mut out);
        out
    }

    /// Like `carried`, without the value itself when it is a borrowed parameter:
    /// `seq` of `mut A seq` lends what `seq` holds, not `seq`.
    fn held(&self, e: &Spanned<Expr>) -> Vec<Origin> {
        let e = strip_marker(e);
        let mut out = self.carried(&e);
        let root = match &e.0 {
            Expr::MutRef(p) => Some(p.root.0.as_str()),
            x => pure_field_root(x),
        };
        let lent = root.and_then(|n| self.lookup(n)).map(|id| &self.vars[id]).is_some_and(|v| matches!(v.param, Some(Mode::Read | Mode::Mut)) && v.ty.is_ref());
        if lent {
            out = out
                .into_iter()
                .flat_map(|o| match o {
                    Origin::Param(b, lt) => self.contents(b, lt),
                    o => vec![o],
                })
                .collect();
            out = self.out_of_place(&e, out);
        }
        out
    }

    fn carried_into(&self, e: &Spanned<Expr>, out: &mut Vec<Origin>) {
        if let Some(o) = self.lent_carried.get(&(e.1.start, e.1.end)) {
            out.extend(o.iter().cloned());
        }
        if let Some(o) = self.call_carried.get(&(e.1.start, e.1.end)) {
            out.extend(o.iter().cloned());
            return;
        }
        match &e.0 {
            Expr::Spread(_) => {}
            Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Char(_) | Expr::Str(_) | Expr::Bytes(_) | Expr::Dollar | Expr::Undefined | Expr::HasTrait(_) => {}
            Expr::Lambda(_) | Expr::Path { .. } | Expr::GenericFn { .. } | Expr::Cast { .. } | Expr::PtrCast { .. } => {}
            Expr::IncDec { .. } | Expr::DerefIncDec { .. } | Expr::AddrOf { .. } => {}
            Expr::Var(n) => {
                if let Some(id) = self.lookup(n) {
                    if self.vars[id].global.is_none() {
                        out.extend(self.origins_of(id));
                    }
                }
            }
            Expr::MutRef(place) => {
                if let Some(id) = self.lookup(&place.root.0) {
                    out.extend(self.origins_of(id));
                }
            }
            Expr::Own(x) | Expr::MutOf(x) | Expr::Unary(_, x) | Expr::Try(x) | Expr::Deref(x) | Expr::Legacy { inner: x, .. } => self.carried_into(x, out),
            Expr::Field { .. } if self.field_contents.contains(&(e.1.start, e.1.end)) => {
                if let Some(id) = self.copied_from(e) {
                    let bits = self.vars[id].param_bits & !CONTENTS_MASK;
                    out.extend(self.out_of_place(e, self.contents(bits, None)));
                }
            }
            Expr::Field { .. } | Expr::Index { .. } if self.lts_known() => {
                // What the whole value holds, then only what this part of it can.
                let mut base = e;
                let mut all = Vec::new();
                while let Expr::Field { base: b, .. } | Expr::Index { base: b, .. } | Expr::Deref(b) = &base.0 {
                    base = b;
                    if self.field_contents.contains(&(b.1.start, b.1.end)) {
                        // `this.text[0..4]`: of the copied text, not of `this`.
                        out.extend(self.unmarked(self.carried(b)));
                        return;
                    }
                    if let Some(o) = self.lent_carried.get(&(b.1.start, b.1.end)) {
                        all.extend(o.iter().cloned());
                    }
                }
                self.carried_into(base, &mut all);
                out.extend(self.out_of_place(e, all));
            }
            Expr::Field { base, .. } | Expr::Index { base, .. } | Expr::Slice { base, .. } => self.carried_into(base, out),
            // Numbers, `bool` and new text (`a + b` gives a new `String`) borrow
            // nothing; operators of user types are calls after lowering.
            Expr::Binary(..) => {}
            Expr::Match { .. } => {} // (in `call_carried`)
            Expr::Ternary(_, a, b) => {
                self.carried_into(a, out);
                self.carried_into(b, out);
            }
            Expr::Tuple(xs) | Expr::Array(xs) => xs.iter().for_each(|x| self.carried_into(x, out)),
            Expr::ArrayRepeat { value, .. } => self.carried_into(value, out),
            Expr::Call(_, args) => args.iter().for_each(|x| self.carried_into(x, out)),
            Expr::MethodCall { recv, args, path, .. } => {
                if !path {
                    self.carried_into(recv, out);
                }
                args.iter().for_each(|x| self.carried_into(x, out));
            }
            Expr::StructLit { name, fields, .. } => {
                for (f, x) in fields {
                    out.extend(self.carried_by_field(&name.0, &f.0, x));
                }
            }
            Expr::Variant { ty, variant, args, .. } => match args {
                VariantArgs::None => {}
                VariantArgs::Tuple(xs, _) => {
                    for (i, x) in xs.iter().enumerate() {
                        out.extend(self.carried_by_field(&ty.0, &format!("{}.{i}", variant.0), x));
                    }
                }
                VariantArgs::Named(xs) => {
                    for (f, x) in xs {
                        out.extend(self.carried_by_field(&ty.0, &format!("{}.{}", variant.0, f.0), x));
                    }
                }
            },
        }
    }

    /// What the borrow stored in variable `id` points to.
    fn origins_of(&self, id: usize) -> Vec<Origin> {
        let mut out: Vec<Origin> = Vec::new();
        for l in self.loans.iter().filter(|l| l.holder == Some(id)) {
            // Borrowed from a parameter that is itself a borrow (`match (mut this)`,
            // `x := mut this.l`): what the caller lent, like borrowing it directly.
            let t = &self.vars[l.target];
            let lent = t.param.is_some() && t.param != Some(Mode::Own) && t.ty.is_ref();
            out.push(Origin::Local {
                target: l.target,
                part: l.part.clone(),
                mutable: l.mutable,
                span: l.span.clone(),
                reborrow: lent || l.reborrow,
                lt: l.lt,
            });
            if lent && !out.iter().any(|o| matches!(o, Origin::Param(b, _) if *b == t.param_bits)) {
                out.push(Origin::Param(t.param_bits, None));
            }
        }
        if self.vars[id].from_param {
            let v = &self.vars[id];
            let of_marks = v.param_marks.iter().fold(0, |m, (b, _)| m | b);
            let mut all = v.param_marks.clone();
            if v.param_bits & !of_marks != 0 || all.is_empty() {
                all.push((v.param_bits & !of_marks, None));
            }
            for (bits, lt) in all {
                // An `own` parameter is no borrow itself: only what it holds is the caller's.
                if v.param == Some(Mode::Own) {
                    out.extend(self.contents(bits, lt));
                } else {
                    out.push(Origin::Param(bits, lt));
                }
            }
        }
        out
    }

    fn with_mutability(origins: Vec<Origin>, mutable: bool) -> Vec<Origin> {
        origins
            .into_iter()
            .map(|o| match o {
                Origin::Local {
                    target,
                    part,
                    span,
                    reborrow,
                    lt,
                    ..
                } => Origin::Local {
                    target,
                    part,
                    mutable,
                    span,
                    reborrow,
                    lt,
                },
                o => o,
            })
            .collect()
    }

    /// Reports an unknown variable, with a hint for lambdas.
    fn missing_var(&mut self, name: &str, span: &Span) {
        if self.fn_types.contains_key(name) {
            self.err(span, format!("`{name}` is a function, not a variable"));
        } else if name == "this" {
            self.err(span, "`this` can only be used in methods that take `this`");
        } else if name == crate::ast::USING_DOT {
            self.err(span, "a member written with a leading `.` needs a `using` block")
                .label("there is no `using` value here")
                .help("write `using (p := ...) { .x = 1; }`, or name the value: `p.x`");
        } else if name == crate::ast::RESULT && self.in_contract {
            self.err(span, "`result` can only be used in `ens`")
                .help("it is the value the function returns, so `req` cannot know it yet");
        } else {
            self.err(span, format!("cannot find variable `{name}`"));
        }
    }

    /// Checks a direct use of the whole variable `id` against active borrows.
    fn access(&mut self, id: usize, kind: Access, span: &Span) {
        self.access_part(id, &[], kind, span);
    }

    /// Checks a use of a part of variable `id` against active borrows: only a borrow of
    /// the same part, of something in it or of something around it is in the way.
    fn access_part(&mut self, id: usize, part: &[String], kind: Access, span: &Span) {
        self.note_capture(id, part, kind, span);
        if matches!(kind, Access::Borrow | Access::BorrowMut)
            && self.vars[id].global == Some(GlobalKind::Mut)
            && !self.errors.iter().any(|d| d.span.start < span.end && span.start < d.span.end && d.msg.starts_with("cannot borrow the `static mut`"))
        {
            let name = self.vars[id].name.clone();
            let decl = self.vars[id].decl.clone();
            let how = if kind == Access::BorrowMut { "lent for changing" } else { "borrowed" };
            self.err(span, format!("cannot borrow the `static mut` `{name}`"))
                .label(format!("`{name}` would be {how} here"))
                .note(decl, "declared here")
                .help(format!(
                    "a `static mut` can change at any time, so it is never borrowed (like Rust 2024); read or write its value directly (`{name}[i]`, `{name}.x`, `{name} = ...`), copy it, or take a pointer: `p := &raw mut {name};` and use `*p` inside `unsafe`"
                ));
        }
        let conflict = self
            .loans
            .iter()
            .find(|l| {
                l.target == id
                    && parts_meet(&l.part, part)
                    && match kind {
                        Access::Read | Access::Borrow | Access::Addr => l.mutable,
                        Access::Write | Access::Move | Access::BorrowMut | Access::AddrMut => true,
                    }
            })
            .cloned();
        if let Some(loan) = conflict {
            let mut name = self.vars[id].name.clone();
            let mut it = "it".to_string();
            if !loan.part.is_empty() {
                // Only a part is borrowed: say which one.
                let lent = part_text(&name, &loan.part);
                name = part_text(&name, part);
                if lent != name {
                    it = format!("`{lent}`");
                }
            }
            let how = if loan.mutable { format!("{it} is lent for changing") } else { format!("{it} is borrowed") };
            let msg = match kind {
                Access::Read => format!("cannot use `{name}` because {how}"),
                Access::Write => format!("cannot change `{name}` because {how}"),
                Access::Move => format!("cannot give away `{name}` because {how}"),
                Access::Borrow => format!("cannot lend `{name}` because {how}"),
                Access::Addr => format!("cannot take the address of `{name}` because {how}"),
                Access::AddrMut => format!("cannot take a writable address of `{name}` because {how}"),
                Access::BorrowMut if loan.mutable => {
                    format!("cannot lend `{name}` for changing because {it} is already lent for changing")
                }
                Access::BorrowMut => format!("cannot lend `{name}` for changing because {how}"),
            };
            let holder = loan.holder.map(|h| self.vars[h].name.clone());
            let help = match holder {
                Some(h) if loan.dropped => format!("`{h}` still uses it, at the latest when it is cleaned up (`Drop`) at the end of its block; end it first with `drop(own {h});` or put it in a block of its own"),
                Some(h) => format!("`{h}` still uses it later; finish using `{h}` first"),
                None => "it is already passed to this call".to_string(),
            };
            self.err(span, msg)
                .label(format!("`{name}` is used here"))
                .note(loan.span, "borrowed here")
                .help(help);
        }
    }

    /// Reports use of a moved variable. Returns `false` if it was moved.
    fn check_not_moved(&mut self, id: usize, span: &Span) -> bool {
        if crate::complete::active() {
            return true; // (the type of a value given away is still of use)
        }
        let name = self.vars[id].name.clone();
        match self.states[id].clone() {
            VarState::Ok => true,
            VarState::Moved(at) => {
                let t = self.vars[id].ty.base;
                let has = |tr: &str| crate::types::has_impl(t, tr);
                let no_copy = self.has_interior_mut(t) || has("std::core::Drop") && !has("std::core::Clone");
                let e = self.err(span, format!("`{name}` was given away and cannot be used any more"))
                    .label("used here")
                    .note(at, "given away here");
                if let Type::Closure(c) = t {
                    if crate::types::closure(c).kind == 2 {
                        e.help(format!("`{name}` gives away a value it uses, so it can be called only once"));
                    }
                } else if !no_copy {
                    e.help(format!("to keep `{name}`, give away a copy instead: `own {name}.copy()`"));
                }
                false
            }
            VarState::MaybeMoved(at) => {
                self.err(span, format!("`{name}` may have been given away"))
                    .label("used here")
                    .note(at, "given away here (in a branch or in an earlier loop iteration)");
                false
            }
            VarState::Unset(at) => {
                self.err(span, format!("`{name}` is used before it gets a value"))
                    .label("used here")
                    .note(at, "declared here without a value")
                    .help(format!("give it a value first: `{name} = ...;`"));
                false
            }
            VarState::Partial(parts) => {
                let m = parts[0].clone();
                let field = format!("{name}.{}", m.path.join("."));
                let (msg, note) = if m.maybe {
                    (format!("`{name}` may have been partly given away: `{field}`"), "given away here (in a branch or in an earlier loop iteration)")
                } else {
                    (format!("`{name}` was partly given away: `{field}`"), "given away here")
                };
                self.err(span, msg)
                    .label("the whole value is used here")
                    .note(m.at, note)
                    .help(format!("its other fields can still be used; to use `{name}` as a whole, give `{field}` a new value first (`{field} = ...;`), or give away a copy instead (`.copy()`)"));
                false
            }
            VarState::Dangling(target, at) => {
                self.err(span, format!("`{name}` borrows `{target}`, which no longer exists"))
                    .label("used here")
                    .note(at, format!("`{target}` is declared here, inside a block that has ended"))
                    .help(format!("declare `{target}` outside the block, so that it lives as long as `{name}`"));
                false
            }
            VarState::MaybeUnset(at) => {
                self.err(span, format!("`{name}` may be used before it gets a value"))
                    .label("used here")
                    .note(at, "declared here without a value")
                    .help(format!("`{name}` gets a value only on some paths (e.g. in an `if` without `else`); set it on every path before using it"));
                false
            }
        }
    }

    /// Like `check_not_moved`, for a part of a variable (`path` of fields):
    /// fine when only other fields were given away. `assign`: the part gets a
    /// new value here, which may put back a field that was given away.
    fn check_part_not_moved(&mut self, id: usize, path: &[String], span: &Span, assign: bool) -> bool {
        let VarState::Partial(parts) = self.states[id].clone() else {
            return self.check_not_moved(id, span);
        };
        if path.is_empty() && !assign {
            return self.check_not_moved(id, span);
        }
        let hit = parts.iter().find(|m| {
            if assign {
                m.path.len() < path.len() && path_prefix(&m.path, path)
            } else {
                path_prefix(&m.path, path) || path_prefix(path, &m.path)
            }
        });
        let Some(m) = hit.cloned() else { return true };
        let name = &self.vars[id].name;
        let field = format!("{name}.{}", m.path.join("."));
        let msg = if m.maybe {
            format!("`{field}` may have been given away")
        } else {
            format!("`{field}` was given away and cannot be used any more")
        };
        self.err(span, msg)
            .label("used here")
            .note(m.at, "given away here")
            .help(format!("give `{field}` a new value first (`{field} = ...;`), or give away a copy instead (`.copy()`)"));
        false
    }

    /// `own p.name` / `p.name.intoBytes()` with `own this`: a field is given
    /// away out of a variable that owns its value, like a partial move in Rust.
    /// Returns whether it is allowed (errors are reported).
    fn move_field(&mut self, e: &Spanned<Expr>, span: &Span, at_return: bool) -> bool {
        let text = way_text(e).unwrap_or_else(|| "it".to_string());
        // At `return` no `own` is written.
        let copy = if at_return { format!("return a copy: `return {text}.copy();`") } else { format!("give away a copy: `own {text}.copy()`") };
        let Some((vspan, path)) = field_chain(&e.0) else { return false };
        let plain_fields = {
            let mut cur = &e.0;
            let mut ok = true;
            while let Expr::Field { base, .. } = cur {
                cur = &base.0;
            }
            if !matches!(cur, Expr::Var(_)) {
                ok = false;
            }
            ok
        };
        let root_name = match field_chain_root(&e.0) {
            Some(n) => n,
            None => return false,
        };
        let Some(id) = self.lookup(&root_name) else { return false };
        if !plain_fields || path.is_empty() {
            self.err(span, format!("cannot give away `{text}`: it is inside an array or behind a pointer"))
                .help(copy);
            return false;
        }
        if !self.check_part_not_moved(id, &path, &vspan, false) {
            return false;
        }
        let v = &self.vars[id];
        if v.global.is_some() {
            self.err(span, format!("cannot give away `{text}`: `{root_name}` is a global variable"))
                .help(copy);
            return false;
        }
        if v.ty.is_ref() {
            self.err(span, format!("cannot give away `{text}`: `{root_name}` is only borrowed"))
                .label("borrowed, not owned")
                .help(copy);
            return false;
        }
        // A value with `Drop` cleans itself up as a whole, so no part can be taken out (like Rust).
        let mut t = Ty::value(v.ty.base);
        for f in &path {
            let f = &(f.clone(), vspan.clone());
            if crate::types::implements(t.base, "std::core::Drop") {
                self.err(span, format!("cannot give away `{text}`: `{}` has the trait `Drop`, so it is cleaned up as a whole", t.base))
                    .help(copy);
                return false;
            }
            if matches!(t.base, Type::Struct(sid) if self.inner_member(sid, f).is_some()) {
                // `f` is a field of the value `Deref` lends, not of `t` itself (like Rust).
                self.err(span, format!("cannot give away `{text}`: `{}` only lends it through `Deref`", t.base))
                    .help(copy);
                return false;
            }
            match self.member_of(t.base, f) {
                // (the field holds only a borrow, `&'a Player p;`: its value has another owner)
                Some(ft) if ft.is_ref() => {
                    self.err(span, format!("cannot give away `{text}`: `{}` is only borrowed", f.0))
                        .label("borrowed, not owned")
                        .help(copy);
                    return false;
                }
                Some(ft) => t = ft,
                None => return false,
            }
        }
        let part = self.part_of(e);
        self.access_part(id, &part, Access::Move, &vspan);
        self.part_given(id, path, span);
        self.moves.insert((e.1.start, e.1.end));
        true
    }

    /// A part of the variable `id` was given away.
    fn part_given(&mut self, id: usize, mut path: Vec<String>, span: &Span) {
        path.truncate(self.whole_union(self.vars[id].ty.base, &path));
        if path.is_empty() {
            self.states[id] = VarState::Moved(span.clone());
            return;
        }
        let mut parts = match self.states[id].clone() {
            VarState::Partial(p) => p,
            _ => Vec::new(),
        };
        parts.retain(|m| !path_prefix(&path, &m.path));
        parts.push(PartMove { path, at: span.clone(), maybe: false });
        self.states[id] = VarState::Partial(parts);
    }

    // ----- places ---------------------------------------------------------

    /// Type of a field of a struct or an element of a tuple (`t.0`); `None` if there is none.
    fn member_of(&self, t: Type, field: &Spanned<String>) -> Option<Ty> {
        match t {
            Type::Struct(sid) => self.inner_member(sid, field).or_else(|| self.read_field_ty(sid, &field.0)),
            Type::Tuple(id) => {
                let i: usize = field.0.parse().ok()?;
                tuple_elems(id).get(i).map(|t| Ty::value(*t))
            }
            _ => None,
        }
    }

    /// The member `field` that the value inside a wrapper has (through `Deref`,
    /// only targets already found by `deref_target`), when the wrapper has no
    /// such field itself or a private one that cannot be used here (like Rust).
    fn inner_member(&self, sid: usize, field: &Spanned<String>) -> Option<Ty> {
        if self.field_ty(sid, &field.0).is_some() && !self.hidden_field(sid, field) {
            return None;
        }
        let inner = self.deref_cache.get(&sid).copied().flatten()?;
        self.member_of(inner, field)
    }

    /// Whether `field` is a private field of a struct of another module.
    pub(super) fn hidden_field(&self, sid: usize, field: &Spanned<String>) -> bool {
        let base = self.base_struct_name(sid);
        if !self.vis.private_fields.contains(&(base.clone(), field.0.clone())) {
            return false;
        }
        let owner = self.vis.item_module.get(&base).cloned().unwrap_or_default();
        !self.vis.same_module(field.1.start, &owner)
    }

    /// Whether `method` is a private method of a type of another module.
    pub(super) fn hidden_method(&self, t: Type, method: &Spanned<String>) -> bool {
        let base = self.base_type_name(t);
        if !self.vis.private_methods.contains(&(base.clone(), method.0.clone())) {
            return false;
        }
        let owner = self.vis.item_module.get(&base).cloned().unwrap_or_default();
        !self.vis.same_module(method.1.start, &owner)
    }

    /// Like `member_of`, reporting a missing field.
    pub(super) fn member_or_err(&mut self, t: Ty, field: &Spanned<String>) -> Option<Ty> {
        self.note_members(t.base, field);
        if t.is_unknown() {
            return None;
        }
        if let Type::Struct(sid) = t.base {
            let own = self.field_ty(sid, &field.0).is_some();
            if (!own || self.hidden_field(sid, field)) && !(field.0 == "len" && self.method_at(t.base, "len").is_some()) {
                let mut inner = self.deref_to(t.base, &field.1, |c, t| c.usable_member(t, field));
                if inner.is_none() && !own {
                    inner = self.deref_to(t.base, &field.1, |c, t| c.direct_member(t, field));
                }
                if let Some(inner) = inner {
                    return self.member_or_err(Ty::value(inner), field);
                }
            }
        }
        if let Some(ft) = self.member_of(t.base, field) {
            if let Type::Struct(sid) = t.base {
                self.check_field_vis(sid, field);
                if crate::types::is_union(sid) && !self.union_quiet {
                    self.union_read(t.base, field);
                }
                if crate::defs::enabled() {
                    crate::defs::record(&field.1, crate::defs::Target::Field(self.base_struct_name(sid), field.0.clone()));
                }
            }
            return Some(ft);
        }
        match t.base {
            Type::Struct(sid) => {
                self.field_or_err(sid, field);
            }
            Type::Tuple(id) => {
                let n = tuple_elems(id).len();
                self.err(&field.1, format!("tuple `{t}` has no element `{}`", field.0))
                    .help(format!("its elements are `.0` to `.{}`", n - 1));
            }
            Type::Result(_) => {
                self.err(&field.1, format!("`{t}` has no fields"))
                    .help("get the value with `match`, `try` or `.or(default)`");
            }
            Type::Enum(id) => {
                let e = self.err(&field.1, format!("enum `{t}` has no fields"));
                if enum_payloads(id).is_empty() {
                    e.help(format!("compare it with `==`, e.g. `x == {t}::Variant`, or use `match`"));
                } else {
                    e.help(format!("get the data of a variant with `match`, e.g. `match (x) {{ {t}::Variant(v) => {{ ... }} _ => {{ }} }}`"));
                }
            }
            Type::Array(_) | Type::Slice(_) if field.0 == "len" => {
                self.err(&field.1, "the length of an array cannot be changed")
                    .help("arrays have a fixed length; it is part of their type");
            }
            Type::Array(_) | Type::Slice(_) => {
                self.err(&field.1, format!("`{t}` has no field `{}`", field.0))
                    .help("an array has `.len`; its elements are `a[i]`");
            }
            _ => {
                let e = self.err(&field.1, format!("type `{t}` has no fields"));
                if matches!(t.base, Type::Borrow(_)) {
                    // `List<&mut T>` made by generic code for a struct `T`.
                    e.label("a borrow of a struct that generic code put inside another value")
                        .help("only generic code can use it for now (through `&T` / `&mut T`), or a `match` when it is in an enum like `Option`");
                }
            }
        }
        None
    }

    /// Reports the use of a private field of a struct of another module.
    fn check_field_vis(&mut self, sid: usize, field: &Spanned<String>) {
        if !self.hidden_field(sid, field) {
            return;
        }
        let base = self.base_struct_name(sid);
        let owner = self.vis.item_module.get(&base).cloned().unwrap_or_default();
        let file = self.vis.file_of(&owner);
        self.err(&field.1, format!("field `{}` of `{base}` is private", field.0))
            .label(format!("only code in `{file}` can use it"))
            .help(format!("mark it `pub` in `{file}` (`pub ... {};`), or use a `pub` method of the struct", field.0));
    }

    /// Reports the use of a private method (`impl Type`, without `pub`) of a type of another module.
    pub(super) fn check_method_vis(&mut self, type_name: &str, method: &Spanned<String>) {
        if !self.vis.private_methods.contains(&(type_name.to_string(), method.0.clone())) {
            return;
        }
        let owner = self.vis.item_module.get(type_name).cloned().unwrap_or_default();
        if self.vis.same_module(method.1.start, &owner) {
            return;
        }
        let file = self.vis.file_of(&owner);
        self.err(&method.1, format!("method `{}` of `{type_name}` is private", method.0))
            .label(format!("only code in `{file}` can call it"))
            .help(format!("write `pub` before the method in `{file}` to call it from other files"));
    }

    fn field_or_err(&mut self, sid: usize, field: &Spanned<String>) -> Option<Ty> {
        let t = self.field_ty(sid, &field.0);
        if t.is_some() && crate::defs::enabled() {
            crate::defs::record(&field.1, crate::defs::Target::Field(self.base_struct_name(sid), field.0.clone()));
        }
        if t.is_none() {
            let sname = self.structs[&sid].name.clone();
            let key = crate::types::instance_of(sid).map(|i| i.0).unwrap_or(sid);
            let is_method = self.methods.contains_key(&(sid, field.0.clone())) || self.methods.contains_key(&(key, field.0.clone()));
            let e = self.err(&field.1, format!("struct `{sname}` has no field `{}`", field.0));
            if is_method {
                e.help(format!("`{0}` is a method: write `{0}()`", field.0));
            }
        }
        t
    }

    /// `resolve_place` for a place that is changed or lent with `mut`.
    fn resolve_place_mut(&mut self, place: &Place) -> Option<PlaceInfo> {
        let old = std::mem::replace(&mut self.deref_write, true);
        let r = self.resolve_place(place);
        self.deref_write = old;
        r
    }

    /// `ICON[0]` with `const u8[] ICON = ...;`: the place is not in the `const` itself but in
    /// what it borrows. That is stored once in the program, so it has an address.
    fn behind_const(&self, id: usize, place: &Place) -> bool {
        let mut t = self.vars[id].ty.base;
        for seg in &place.path {
            t = match (t, seg) {
                (Type::Slice(_), _) => return true,
                (t, _) if t.amp().is_some() => return true,
                (Type::Struct(s), Seg::Field(f)) => match self.field_ty(s, &f.0) {
                    Some(f) => f.base,
                    None => return false,
                },
                (Type::Array(_), Seg::Index(..)) => match t.elem() {
                    Some(e) => e,
                    None => return false,
                },
                _ => return false,
            };
        }
        false
    }

    /// Resolves a place like `p.x` or `r.pos.y`, reporting errors.
    fn resolve_place(&mut self, place: &Place) -> Option<PlaceInfo> {
        let (name, span) = &place.root;
        let Some(root) = self.lookup(name) else {
            self.missing_var(name, span);
            return None;
        };
        let mut part = Vec::new();
        for seg in &place.path {
            match seg {
                Seg::Field(f) => part.push(f.0.clone()),
                _ => {
                    break;
                }
            }
        }
        let target = std::mem::take(&mut self.assign_target);
        let raw = self.raw_place;
        let assign = target && part.len() == place.path.len();
        if !self.check_part_not_moved(root, &part, span, assign) {
            return None;
        }
        // `&raw const C` only takes the address of a `static mut` (safe, like Rust).
        if !std::mem::take(&mut self.raw_place) || self.const_ctx.is_some() {
            self.const_global_use(root, span);
        }
        let mut ty = Ty::value(self.vars[root].ty.base);
        self.expr_types.note(&(Expr::Var(name.clone()), span.clone()), self.vars[root].ty);
        let mut packed = None;
        // The first field of a union on the way, and whether only its place is
        // used from there on (nothing is read or cleaned up).
        let mut union_at: Option<(Type, Spanned<String>)> = None;
        let mut only_place = target || raw;
        let quiet = std::mem::replace(&mut self.union_quiet, true);
        let mut through_read: Option<String> = None;
        let (mut via_borrow, mut via_read) = (false, false);
        for (i, seg) in place.path.iter().enumerate() {
            let of = ty.base;
            if union_at.is_some() {
                only_place &= match seg {
                    Seg::Field(f) => match of {
                        Type::Struct(id) => self.field_ty(id, &f.0).is_some(),
                        _ => true,
                    },
                    Seg::Index(..) => matches!(of, Type::Array(_)),
                };
            } else if let (Type::Struct(id), Seg::Field(f)) = (of, seg) {
                if crate::types::is_union(id) && self.field_ty(id, &f.0).is_some() {
                    union_at = Some((of, f.clone()));
                }
            }
            let next = match seg {
                Seg::Field(f) => self.member_or_err(ty, f),
                Seg::Index(i, _) => {
                    self.union_quiet = quiet;
                    let t = self.check_index(ty, i);
                    self.union_quiet = true;
                    t
                }
            };
            let Some(next) = next else {
                self.union_quiet = quiet;
                return None;
            };
            ty = next;
            packed = match seg {
                Seg::Field(f) => self.packed_field(packed, of, &f.0, ty),
                Seg::Index(..) => packed.filter(|_| matches!(of, Type::Array(_))),
            };
            via_borrow |= ty.is_ref();
            via_read |= ty.reference == RefKind::Shared;
            if ty.reference == RefKind::Shared && matches!(seg, Seg::Field(_)) && through_read.is_none() {
                let part = Place { root: place.root.clone(), path: place.path[..=i].to_vec() };
                through_read = Some(place_string(&part));
            }
        }
        self.union_quiet = quiet;
        if let Some((u, f)) = union_at {
            if !only_place || (target && !crate::types::union_part(ty.base)) {
                self.union_read(u, &f);
            }
        }
        if let (true, Some(part)) = (self.deref_write, through_read) {
            self.err(&place.root.1, format!("cannot change `{}`: `{part}` is a read borrow", place_string(place)))
                .label("the field keeps a borrow only for reading")
                .help("let the struct borrow for changing: `&'a mut T field;`, and lend the value with `mut`");
            return None;
        }
        let part = self.part_of(&place.to_expr());
        Some(PlaceInfo { root, part, ty, via_borrow, via_read, packed })
    }

    /// Reading or lending a field of a union needs `unsafe` (like Rust).
    fn union_read(&mut self, u: Type, field: &Spanned<String>) {
        if self.unsafe_depth > 0 {
            return;
        }
        self.err(&field.1, format!("reading field `{}` of the union `{u}` is allowed only inside `unsafe {{ ... }}`", field.0))
            .label("the union does not know which field holds a value")
            .help("make sure this field was the last one written, then put the code inside `unsafe { ... }`; giving the field a new value (`u.f = v;`) needs none");
    }

    /// The part of the path that can be given away on its own: the fields of a
    /// union share one place, so with one of them the whole union is gone.
    fn whole_union(&self, root: Type, path: &[String]) -> usize {
        let mut t = root;
        for (i, f) in path.iter().enumerate() {
            if matches!(t, Type::Struct(id) if crate::types::is_union(id)) {
                return i;
            }
            match self.member_of(t, &(f.clone(), 0..0)) {
                Some(ft) => t = ft.base,
                None => break,
            }
        }
        path.len()
    }

    /// The packed struct that field `f` (of type `ft`) of a value of type `of`
    /// lies in; `outer` is the one `of` itself lies in.
    fn packed_field(&self, outer: Option<Type>, of: Type, f: &str, ft: Ty) -> Option<Type> {
        if ft.is_ref() {
            return None; // the borrowed value lies elsewhere
        }
        let (mut of, mut outer) = (of, outer);
        for _ in 0..32 {
            let Type::Struct(id) = of else { return outer };
            if self.structs.get(&id).is_some_and(|s| s.fields.iter().any(|x| x.0 == f)) {
                return if crate::types::is_packed(id) { Some(of) } else { outer };
            }
            // Through a wrapper with `Deref`: the value lies elsewhere.
            of = self.deref_cache.get(&id).copied().flatten()?;
            outer = None;
        }
        None
    }

    /// The packed struct that the place `e` lies in, also behind a pointer (`(*p).size`).
    fn packed_expr(&self, e: &Expr) -> Option<Type> {
        match e {
            Expr::Field { base, field } => {
                let of = self.inner_mut_place(&base.0, &mut false)?;
                let ft = self.member_of(of, field)?;
                self.packed_field(self.packed_expr(&base.0), of, &field.0, ft)
            }
            Expr::Index { base, .. } => {
                let of = self.inner_mut_place(&base.0, &mut false)?;
                self.packed_expr(&base.0).filter(|_| matches!(of, Type::Array(_)))
            }
            _ => None,
        }
    }

    /// Reports a borrow or a `&` of a place in a packed struct whose address may
    /// be wrong for its type. Returns `true` if it is an error.
    fn unaligned(&mut self, packed: Option<Type>, t: Type, span: &Span, what: &str) -> bool {
        let Some(p) = packed.filter(|_| crate::types::needs_alignment(t)) else { return false };
        self.err(span, format!("cannot {what}: it lies in the packed struct `{p}`, so its address may be wrong for `{t}`"))
            .label(format!("`{t}` needs an aligned address"))
            .help("take its value or make a copy; for a pointer write `&raw const` / `&raw mut` and use `p.readUnaligned()` / `p.writeUnaligned(v)`");
        true
    }

    /// The first field on the way to place `e` that keeps a borrow only for
    /// reading (`v.p` of `v.p.score` with `&'a Player p;`).
    fn read_borrow_part(&self, e: &Expr) -> Option<String> {
        match e {
            Expr::Field { base, field } => {
                if let Some(p) = self.read_borrow_part(&base.0) {
                    return Some(p);
                }
                let b = self.expr_place(&base.0)?;
                let t = self.member_of(b.ty.base, field)?;
                (t.reference == RefKind::Shared).then(|| place_text(e)).flatten()
            }
            Expr::Index { base, .. } => self.read_borrow_part(&base.0),
            _ => None,
        }
    }

    /// Like `resolve_place`, for an expression; `None` (silently) if it is not a place.
    fn expr_place(&self, e: &Expr) -> Option<PlaceInfo> {
        let info = self.place_info(e)?;
        Some(PlaceInfo { part: self.part_of(&(e.clone(), 0..0)), ..info })
    }

    /// `expr_place` without the part.
    fn place_info(&self, e: &Expr) -> Option<PlaceInfo> {
        match e {
            Expr::Var(n) => {
                let root = self.lookup(n)?;
                Some(PlaceInfo {
                    part: Vec::new(),
                    root,
                    ty: Ty::value(self.vars[root].ty.base),
                    via_borrow: false,
                    via_read: false,
                    packed: None,
                })
            }
            Expr::Field { base, field } => {
                let b = self.place_info(&base.0)?;
                let ty = self.member_of(b.ty.base, field)?;
                Some(PlaceInfo {
                    part: Vec::new(),
                    root: b.root,
                    ty,
                    via_borrow: b.via_borrow || ty.is_ref(),
                    via_read: b.via_read || ty.reference == RefKind::Shared,
                    packed: self.packed_field(b.packed, b.ty.base, &field.0, ty),
                })
            }
            Expr::Index { base, index } => {
                let b = self.place_info(&base.0)?;
                if let Some(&out) = self.index_out.get(&(index.1.start, index.1.end)) {
                    // An element reached through an indexer (`index` / `indexMut`).
                    return Some(PlaceInfo { part: Vec::new(), root: b.root, ty: Ty::value(out), via_borrow: b.via_borrow, via_read: b.via_read, packed: None });
                }
                Some(PlaceInfo {
                    part: Vec::new(),
                    root: b.root,
                    ty: Ty::value(b.ty.base.elem().or_else(|| self.cached_view(b.ty.base))?),
                    via_borrow: b.via_borrow,
                    via_read: b.via_read,
                    packed: b.packed.filter(|_| matches!(b.ty.base, Type::Array(_))),
                })
            }
            // `*b` on a wrapper with `Deref` (not through a pointer).
            Expr::Deref(p) => {
                let b = self.place_info(&p.0)?;
                if let Some((elem, w)) = b.ty.base.amp() {
                    return Some(PlaceInfo { part: Vec::new(), root: b.root, ty: Ty::value(elem), via_borrow: true, via_read: b.via_read || !w, packed: None });
                }
                let Type::Struct(sid) = b.ty.base else { return None };
                Some(PlaceInfo {
                    part: Vec::new(),
                    root: b.root,
                    ty: Ty::value(self.deref_cache.get(&sid).copied().flatten()?),
                    via_borrow: b.via_borrow,
                    via_read: b.via_read,
                    packed: None,
                })
            }
            _ => None,
        }
    }

    /// Checks the index expressions inside a place like `people[i].pos`.
    fn check_place_indexes(&mut self, e: &Expr) {
        match e {
            Expr::Field { base, .. } => self.check_place_indexes(&base.0),
            Expr::Index { base, index } => {
                self.check_place_indexes(&base.0);
                if let Some(&k) = self.index_keys.get(&(index.1.start, index.1.end)) {
                    // The key of an indexer, again after a peek forgot the
                    // types of its literals (`v[0].isNull()`: `0` is a `usize`).
                    self.check_expr_expect(index, Ty::value(k), Ctx::Read);
                    self.take_origins();
                } else if !self.index_calls.contains_key(&(index.1.start, index.1.end)) {
                    self.check_index_value(index);
                }
            }
            _ => {}
        }
    }

    /// Checks an index (`i`, `$ - 1`): it must be an integer. Returns its value
    /// when it is known while compiling (`$` is `last`).
    fn check_index_value(&mut self, index: &Spanned<Expr>) -> Ty {
        self.dollar += 1;
        let t = self.check_expr(index, Some(Ty::value(Type::Usize)), Ctx::Read);
        self.dollar -= 1;
        self.take_origins();
        if !t.is_unknown() && t.base != Type::Usize {
            self.note_lit(index, Type::Usize);
            let e = self.err(&index.1, format!("an index must be `usize`, this is `{t}`"));
            if t.base.is_numeric() {
                e.help("lengths and indexes are `usize`, like in Rust; convert it with a cast: `a[(usize)i]`");
            }
        }
        t
    }

    /// `base[index]` where `base` has type `bt`: checks the index and returns
    /// the element type. A constant index of an array must be in range.
    /// An array whose length is a number (not a parameter `N`).
    fn known_len_array(t: Type) -> Option<usize> {
        match t {
            Type::Array(id) if crate::types::len_param(array_info(id).1).is_none() => Some(id),
            _ => None,
        }
    }

    fn check_index(&mut self, bt: Ty, index: &Spanned<Expr>) -> Option<Ty> {
        if matches!(bt.base, Type::Struct(_) | Type::Enum(_) | Type::Tuple(_) | Type::Result(_)) || crate::types::IMPL_BUILTINS.contains(&bt.base) {
            // `cfg["port"]` with `impl Index<K>`, `text[r]` with `impl Index<Range> for string`.
            let write = self.deref_write;
            // `text[$]`: `$` is `text.len() - 1` (put in by `lower`).
            let dollar = has_dollar(&index.0) && !self.indexers_of(bt.base).is_empty();
            if dollar {
                self.dollar += 1;
                if !self.has_len(bt.base) {
                    self.err(&index.1, format!("`$` needs the length of `{}`, but it has no `impl Len`", bt.base))
                        .help("give the type `impl Len { usize fn len(this) { ... } }`");
                }
                self.op_uses.insert((index.1.start, index.1.end), op_traits::OpUse::LenDollar);
            }
            let r = self.pick_indexer(bt.base, index, write);
            if dollar {
                self.dollar -= 1;
            }
            if let Some(r) = r {
                return r;
            }
        }
        let Some(elem) = self.view_elem(bt.base) else {
            self.check_index_value(index);
            if !bt.is_unknown() {
                let e = self.err(&index.1, format!("`{bt}` cannot be indexed with `[ ]`"));
                e.label("not an array");
                if matches!(bt.base, Type::Tuple(_)) {
                    e.help("get an element of a tuple with `.0`, `.1`, ...");
                }
            }
            return None;
        };
        self.check_index_value(index);
        if let Type::Struct(sid) = bt.base {
            if self.deref_write && self.deref_views.contains(&sid) && !crate::types::has_impl(bt.base, "std::core::DerefMut") {
                let w = bt.base;
                let wn = self.base_type_name(w);
                self.err(&index.1, format!("cannot change an element inside `{w}`: `{w}` has `Deref` but not `DerefMut`"))
                    .label("a change goes through `derefMut`")
                    .help(format!("only reading works here; give `{wn}` the trait `DerefMut` to allow changes"));
            }
        }
        if let Some(id) = Self::known_len_array(bt.base) {
            let len = array_info(id).1 as i128;
            if let Some(v) = const_index(&index.0, len - 1) {
                if v < 0 || v >= len {
                    let valid = if len == 0 {
                        "it has no elements".to_string()
                    } else {
                        format!("valid indexes are 0 to {}", len - 1)
                    };
                    self.err(&index.1, format!("index {v} is out of bounds for `{bt}`"))
                        .label(valid)
                        .help("indexes start at 0; the last element is `[$]`");
                }
            }
        }
        Some(Ty::value(elem))
    }

    /// A place used where a read borrow is possible (`v := list`, `show(p.name)`).
    /// Copy types are copied; other values are lent for reading.
    fn bind_place(&mut self, info: &PlaceInfo, span: &Span) -> (Ty, Vec<Origin>) {
        let base = info.ty.base;
        if info.ty.is_copy() && !self.forced_borrow(span) {
            self.access_part(info.root, &info.part, Access::Read, span);
            return plain(base);
        }
        self.unaligned(info.packed, base, span, "borrow this value");
        self.borrows.insert((span.start, span.end), ());
        let root_ty = self.vars[info.root].ty;
        let origins = if info.via_borrow && !root_ty.is_ref() {
            self.access_part(info.root, &info.part, Access::Read, span);
            self.field_borrow(info, false, span)
        } else if info.via_borrow && self.vars[info.root].param.is_some() {
            // `this.p` with `&'a Player p;`: what the parameter keeps, not the parameter.
            self.access_part(info.root, &info.part, Access::Read, span);
            let mut o = self.out_of_part(info.root, &info.part, self.contents(self.vars[info.root].param_bits & !CONTENTS_MASK, None));
            if root_ty.reference == RefKind::Mut && !info.via_read {
                // While it is used, nothing may change through the field.
                o.push(Origin::Local { target: info.root, part: info.part.clone(), mutable: false, span: span.clone(), reborrow: true, lt: None });
            }
            o
        } else if root_ty.is_ref() {
            // Borrowing from a borrow: point to the same data.
            self.access_part(info.root, &info.part, Access::Read, span);
            let mut o = Self::with_mutability(self.origins_of(info.root), false);
            if root_ty.reference == RefKind::Mut {
                // While the new borrow is used, nothing may change through `root`.
                o.push(Origin::Local {
                    target: info.root,
                    part: info.part.clone(),
                    mutable: false,
                    span: span.clone(),
                    reborrow: true,
                    lt: None,
                });
            }
            o
        } else {
            self.access_part(info.root, &info.part, Access::Borrow, span);
            vec![Origin::Local {
                target: info.root,
                part: info.part.clone(),
                mutable: false,
                span: span.clone(),
                reborrow: false,
                lt: None,
            }]
        };
        (
            Ty {
                base,
                reference: RefKind::Shared,
            },
            origins,
        )
    }

    /// Whether the place at `span` must be borrowed although its type is copied.
    fn forced_borrow(&self, span: &Span) -> bool {
        self.borrow_copy_at == Some((span.start, span.end))
    }

    /// Reports why the value at `root` cannot be changed; returns `true` if it can.
    /// Conflicts with active borrows are checked separately by `access`.
    /// `action` describes the change, e.g. "change `p.x`".
    fn check_changeable(&mut self, root: usize, span: &Span, action: &str) -> bool {
        let name = self.vars[root].name.clone();
        let ty = self.vars[root].ty;
        let decl = self.vars[root].decl.clone();
        if let Some(kind) = self.vars[root].global {
            match kind {
                GlobalKind::Mut => {
                    self.const_global_use(root, span);
                    return true;
                }
                GlobalKind::Const => {
                    let local = !self.global_ids.contains_key(&name);
                    self.err(span, format!("cannot {action}: `{name}` is a `const`"))
                        .note(decl, "declared here")
                        .help(if local {
                            format!("a `const` never changes; for a value that changes declare `mut {} {name} = ...;`", ty.base)
                        } else {
                            format!("a `const` never changes; for a global that changes declare `static mut {} {name} = ...;`", ty.base)
                        });
                }
                GlobalKind::Static => {
                    self.err(span, format!("cannot {action}: the global `{name}` is not `mut`"))
                        .note(decl, "declared here")
                        .help(format!("declare it as `static mut {} {name} = ...;` to change it", ty.base));
                }
            }
            return false;
        }
        if self.vars[root].param == Some(Mode::Read) && matches!(ty.base, Type::Ptr(_) | Type::Ref(_)) {
            // `mut *mut u8 p`: the parameter is a variable of the function.
            if self.vars[root].mutable {
                return true;
            }
            self.pointer_param_err(root, span, action);
            return false;
        }
        match (self.vars[root].param, ty.reference) {
            (_, RefKind::Mut) => true,
            (Some(Mode::Read), _) => {
                let help = if name == "this" {
                    "declare the method with `mut this` to change it".to_string()
                } else {
                    format!("declare the parameter as `mut {} {name}` to change the caller's value", ty.base)
                };
                self.err(span, format!("cannot {action}: `{name}` is a read-only parameter"))
                    .note(decl, "declared here")
                    .help(help);
                false
            }
            (_, RefKind::Shared) => {
                // Name the borrowed variable when there is exactly one.
                let targets: Vec<String> = self
                    .origins_of(root)
                    .iter()
                    .filter_map(|o| match o {
                        Origin::Local { target, .. } => Some(self.vars[*target].name.clone()),
                        _ => None,
                    })
                    .collect();
                let help = match targets.as_slice() {
                    _ if self.match_reads.contains(&root) => format!(
                        "`match` lends the data only for reading; write `match (mut ...)` to change `{name}`"
                    ),
                    _ if self.vars[root].loop_var => format!(
                        "`{name}` only reads the elements; write `foreach (mut {name} in ...)` to change them"
                    ),
                    [src] if !self.vars[root].from_param => format!(
                        "`{name}` borrows `{src}`{}. For your own copy write `mut {name} := own {src}.copy();`, to change `{src}` itself write `{name} := mut {src};`",
                        if matches!(ty.base, Type::Struct(_)) { " (a plain struct is never copied by itself)" } else { "" }
                    ),
                    _ => format!(
                        "borrow it with `mut` to change it (`{name} := mut x`), or make your own copy with `mut {name} := own x.copy();`"
                    ),
                };
                self.err(span, format!("cannot {action}: `{name}` is a read-only borrow"))
                    .note(decl, "borrowed here")
                    .help(help);
                false
            }
            (_, RefKind::None) => {
                if self.vars[root].mutable {
                    true
                } else {
                    let help = if self.match_copies.contains(&root) {
                        format!("`{name}` is a copy: a number or `bool` inside an enum is never lent; to change it, put a new variant in its place (`x = E::Variant(...)`)")
                    } else if self.vars[root].for_init {
                        format!("a loop variable that changes must be `mut`: write `for (mut {name} := ...; ...; ...)`")
                    } else if matches!(self.vars[root].ty.base, Type::Ptr(_) | Type::Ref(_)) {
                        format!("declare it as `mut {} {name} = ...;` or `mut {name} := ...;`", self.vars[root].ty.base)
                    } else {
                        format!("declare it as `mut {name} := ...;`")
                    };
                    self.err(span, format!("cannot {action} because `{name}` is not `mut`"))
                        .note(decl, "declared here")
                        .help(help);
                    false
                }
            }
        }
    }

    /// A pointer parameter cannot be changed itself (only the data it points to).
    fn pointer_param_err(&mut self, id: usize, span: &Span, action: &str) {
        let name = self.vars[id].name.clone();
        let decl = self.vars[id].decl.clone();
        let ty = self.vars[id].ty.base;
        if ty.amp().is_some() {
            self.err(span, format!("cannot {action}: `{name}` is a read-only parameter"))
                .label("the parameter keeps the borrow the caller gave")
                .note(decl, "declared here")
                .help(format!("to change the value it borrows, write `*{name} = ...`; to borrow something else, declare the parameter as `mut {ty} {name}`"));
            return;
        }
        self.err(span, format!("cannot {action}: `{name}` is a read-only parameter"))
            .label("a pointer parameter keeps the address the caller gave")
            .note(decl, "declared here")
            .help(format!(
                "to move the pointer inside this function, declare `mut {ty} {name}`; to change the caller's pointer, declare `&mut {ty} {name}`, write `*{name} = ...` and call with `f(&mut ptr)`"
            ));
    }

    // ----- statements ---------------------------------------------------

    /// Returns `true` when the block always ends with `return`.
    fn check_block(&mut self, block: &Block) -> bool {
        self.scopes.push(HashMap::default());
        let mut returns = false;
        for (stmt, span) in block {
            self.expire_loans(span);
            if self.check_stmt(stmt, span) {
                returns = true;
            }
        }
        self.leave_scope();
        returns
    }

    /// Returns `true` when the statement always returns from the function.
    fn check_stmt(&mut self, stmt: &Stmt, span: &Span) -> bool {
        let saved = std::mem::take(&mut self.one_access);
        let returns = match self.op_stmt(stmt, span) {
            Some(r) => r,
            None => self.check_stmt_inner(stmt, span),
        };
        self.check_one_access();
        self.one_access = saved;
        returns
    }

    fn check_stmt_inner(&mut self, stmt: &Stmt, span: &Span) -> bool {
        match stmt {
            Stmt::Let {
                mutable,
                ty,
                name,
                value,
                colon_eq_with_type,
            } => {
                if let Some(cs) = colon_eq_with_type {
                    self.err(cs, "`:=` cannot be combined with an explicit type")
                        .label("use `=` here")
                        .help(format!(
                            "write `{} {} = ...;` or `{} := ...;`",
                            ty.as_ref().map(|t| t.0.to_string()).unwrap_or("type".to_string()),
                            name.0,
                            name.0
                        ));
                }
                if let Some(own) = self.keeps_temp(ty.as_ref(), value) {
                    // `r := &count();`: the value gets a hidden variable, so it lives as long as `r`.
                    self.op_uses.insert((value.1.start, value.1.end), OpUse::KeepTemp(own));
                    let mut returns = false;
                    for (s, at) in op_traits::keep_temp(stmt, span, own) {
                        returns |= self.check_stmt_inner(&s, &at);
                    }
                    return returns;
                }
                self.own_site(value);
                let (var_ty, origins) = match ty {
                    Some(te) => match self.resolve_type(te, false, false) {
                        Some(t) => {
                            let found = self.check_expr_expect(value, t, Ctx::Bind);
                            let t = Ty {
                                base: t.base,
                                reference: found.reference,
                            };
                            (t, self.take_origins())
                        }
                        None => {
                            self.check_expr(value, None, Ctx::Bind);
                            self.take_origins();
                            (Ty::unknown(), Vec::new())
                        }
                    },
                    None => {
                        let hint = self.lit_hints.get(&(name.1.start, name.1.end)).map(|&t| Ty::value(t));
                        let t = match hint {
                            // `r := 2..<4;` used as `Range<usize>`: the literal gets that type.
                            Some(h) if is_range_literal(&value.0) => {
                                let Expr::StructLit { name: rn, .. } = &value.0 else { unreachable!() };
                                let ranged = self.generic_structs.get(&rn.0).map(|g| g.template).and_then(|t| self.instantiate(t, vec![crate::types::GArg::Type(h.base)]));
                                match ranged {
                                    Some(sid) => self.check_expr_expect(value, Ty::value(Type::Struct(sid)), Ctx::Bind),
                                    None => self.check_expr(value, None, Ctx::Bind),
                                }
                            }
                            _ => self.check_expr(value, hint, Ctx::Bind),
                        };
                        let origins = self.take_origins();
                        if t.base == Type::Void {
                            self.err(&value.1, "a `void` function call has no value to store");
                            (Ty::unknown(), origins)
                        } else {
                            (t, origins)
                        }
                    }
                };
                let line = match ty {
                    Some(te) => format!("{}{} {} = {{}};", if *mutable { "mut " } else { "" }, te.0, name.0),
                    None => format!("{}{} := {{}};", if *mutable { "mut " } else { "" }, name.0),
                };
                self.literal_own_check(value, &line);
                let mut origins = origins;
                if carries_borrow(var_ty.base) {
                    origins.extend(self.carried(value));
                }
                let id = self.declare(name, var_ty, *mutable);
                self.vars[id].lit = ty.is_none() && (is_int_literal(&value.0) || is_range_literal(&value.0) || gives_int_literals(&value.0)) && !self.lit_hints.contains_key(&(name.1.start, name.1.end));
                self.hold(id, origins);
                false
            }

            Stmt::Asm { template, operands } => {
                self.check_asm(template, operands);
                false
            }
            Stmt::Assign { target, value } => {
                self.own_site(value);
                if target.is_plain_var() {
                    self.assign_var(&target.root, value);
                } else if let Some(open) = self.open_place(target) {
                    // `r.x = 5;` through a borrow `&mut Point r`: `(*r).x = 5;`.
                    self.own_lit_site = None;
                    return self.check_stmt_inner(&Stmt::DerefAssign { target: open, value: value.clone() }, span);
                } else {
                    self.assign_field(target, value);
                }
                self.literal_own_check(value, &format!("{} = {{}};", place_string(target)));
                self.take_origins();
                false
            }

            Stmt::If {
                cond,
                then_block,
                else_block,
            } => {
                // `if const (T : Debug)`: in the block `T` has the trait.
                let asked = match &cond.0 {
                    Expr::HasTrait(w) => self.asked_bounds(w),
                    _ => {
                        self.check_expr_expect(cond, Ty::value(Type::Bool), Ctx::Read);
                        None
                    }
                };
                let before = self.snapshot();
                let old = asked.map(|(p, more)| {
                    let old = crate::types::param_bounds(p);
                    crate::types::set_param_bounds(p, more);
                    (p, old)
                });
                let then_returns = self.check_block(then_block);
                if let Some((p, old)) = old {
                    crate::types::set_param_bounds(p, old);
                }
                let after_then = self.snapshot();
                self.restore(&before);
                let else_returns = match else_block {
                    Some(b) => self.check_block(b),
                    None => false,
                };
                match (then_returns, else_returns) {
                    (true, true) => {}
                    // Only the branch that continues matters for the code after `if`.
                    (true, false) => {}
                    (false, true) => self.restore(&after_then),
                    (false, false) => self.merge_with(&after_then),
                }
                then_returns && else_returns
            }

            Stmt::While { cond, body } => self.check_loop(Some(cond), body, &[], false, None),

            Stmt::DoWhile { body, cond } => self.check_loop(Some(cond), body, &[], true, None),

            Stmt::For {
                init,
                cond,
                step,
                body,
            } => {
                // Variables of the header are visible only in the loop.
                self.scopes.push(HashMap::default());
                for (s, sp) in init {
                    self.expire_loans(sp);
                    if let Stmt::Let { .. } = s {
                        self.check_stmt(s, sp);
                        let id = self.vars.len() - 1;
                        self.vars[id].for_init = true;
                    } else {
                        self.check_stmt(s, sp);
                    }
                }
                let ends = self.check_loop(cond.as_ref(), body, step, false, None);
                self.leave_scope();
                ends
            }

            Stmt::Foreach {
                mutable,
                var,
                iter,
                body,
            } => match iter {
                ForeachIter::Items(e) if matches!(&e.0, Expr::Var(n) if self.is_pack_var(n)) => {
                    let each = EachVar::Pack { mutable: *mutable, var, iter: e };
                    self.check_loop(None, body, &[], false, Some(each))
                }
                ForeachIter::Items(e) if self.value_behind(e).is_some() => {
                    // `foreach (x in r)` through a borrow: `foreach (x in *r)`, like Rust.
                    let mut open = self.value_behind(e).unwrap_or_else(|| e.clone());
                    // An iterator behind `&mut` goes on in its place: `foreach (x in mut *r)`.
                    let lent = matches!(e.0, Expr::MutRef(_) | Expr::MutOf(_));
                    let r = if lent { Type::Unknown } else { self.peek_type(e).base };
                    if r.amp().is_some_and(|(_, m)| m) && self.foreach_iterator(&open).is_some_and(|(via, _)| !via) {
                        if let Some(p) = expr_to_place(e) {
                            open = self.value_behind(&(Expr::MutRef(p), e.1.clone())).unwrap_or(open);
                        }
                    }
                    let each = Stmt::Foreach { mutable: *mutable, var: var.clone(), iter: ForeachIter::Items(open), body: body.clone() };
                    self.check_stmt(&each, span)
                }
                ForeachIter::Items(e) if self.foreach_iterator(e).is_some() => {
                    let (via, copy) = self.foreach_iterator(e).unwrap();
                    if *mutable {
                        self.err(&var.1, "the values of an iterator are new values, `foreach (mut ...)` cannot change them")
                            .help(format!("remove `mut`: `foreach ({} in ...)`, and keep a value in a `mut` variable if it must change", var.0));
                    }
                    self.op_uses.insert(op_traits::iter_key(&e.1), OpUse::IterLoop(via, copy));
                    let lowered = op_traits::iter_loop(var, e, body, via, copy, span);
                    self.check_stmt(&lowered, span)
                }
                ForeachIter::Items(e) => {
                    let each = EachVar::Items {
                        mutable: *mutable,
                        var,
                        iter: e,
                    };
                    self.check_loop(None, body, &[], false, Some(each))
                }
                ForeachIter::Range { lo, hi, inclusive } if self.range_of_other_type(lo, hi) => {
                    // `foreach (c in 'a'..'z')`: not a number, so through the range's iterator
                    // (`Iterable` of `RangeInclusive<char>`, its `Step`).
                    let items = op_traits::range_items(lo, hi, *inclusive);
                    let each = Stmt::Foreach { mutable: *mutable, var: var.clone(), iter: ForeachIter::Items(items), body: body.clone() };
                    self.check_stmt(&each, span)
                }
                ForeachIter::Range { lo, hi, .. } => {
                    // The ends are computed once, before the loop.
                    let (lt, ht) = if is_untyped_literal(&lo.0) && !is_untyped_literal(&hi.0) {
                        let ht = self.check_expr(hi, None, Ctx::Read);
                        (self.check_expr(lo, Some(ht), Ctx::Read), ht)
                    } else {
                        let lt = self.check_expr(lo, None, Ctx::Read);
                        (lt, self.check_expr(hi, Some(lt), Ctx::Read))
                    };
                    self.take_origins();
                    let mut ty = lt;
                    for (t, e) in [(lt, lo), (ht, hi)] {
                        if !t.is_unknown() && !t.base.is_int() {
                            self.err(&e.1, format!("a range `..` needs integers, this is `{t}`"))
                                .help("e.g. `foreach (i in 0..9)`");
                            ty = Ty::unknown();
                        }
                    }
                    if !lt.is_unknown() && !ht.is_unknown() && lt.base != ht.base && !ty.is_unknown() {
                        self.err(&hi.1, format!("both ends of the range must have the same type, found `{lt}` and `{ht}`"))
                            .help(format!("convert one end with a cast, e.g. `({lt})`"));
                    }
                    if *mutable {
                        self.err(&var.1, "the numbers of a range cannot be changed")
                            .help(format!("remove `mut`: `foreach ({} in ...)`", var.0));
                    }
                    let each = EachVar::Range { var, ty };
                    self.check_loop(None, body, &[], false, Some(each))
                }
            },

            Stmt::Uninit { mutable, ty, name } => {
                // `i32 x;` – the value comes later; reading before that is an error.
                let t = self.resolve_type(ty, false, false);
                let id = self.declare(name, t.map(|t| Ty::value(t.base)).unwrap_or(Ty::unknown()), *mutable);
                self.vars[id].deferred = true;
                self.states[id] = VarState::Unset(name.1.clone());
                false
            }

            Stmt::Const { ty, name, value } => {
                self.check_local_const(ty, name, value);
                false
            }

            Stmt::Func(_) => false, // (taken out by the module loader)
            Stmt::Break | Stmt::Continue => {
                let is_break = matches!(stmt, Stmt::Break);
                let word = if is_break { "break" } else { "continue" };
                if self.loops.is_empty() && self.loop_head {
                    self.err(span, format!("`{word}` cannot be used in the head of a loop"))
                        .label("only the body of the loop can leave it")
                        .help("compute the value before the loop, or in its body");
                    return true;
                }
                if self.loops.is_empty() {
                    self.err(span, format!("`{word}` can only be used inside a loop"))
                        .help("use it inside `while`, `do ... while` or `for`; to leave a function, use `return`");
                    return true;
                }
                // Borrows held by variables of the body end when the body is left.
                let body_vars = self.loops.last().unwrap().body_vars;
                self.check_clean_up(&|v| v >= body_vars);
                let here = self.snapshot();
                self.loans.retain(|l| !l.holder.is_some_and(|h| h >= body_vars));
                self.end_targets(&|v| v >= body_vars);
                let snap = self.snapshot();
                self.restore(&here);
                let ctx = self.loops.last_mut().unwrap();
                let slot = if is_break { ctx.breaks.take() } else { ctx.continues.take() };
                let merged = match slot {
                    None => snap,
                    Some(old) => self.merge_snapshots(&old, &snap),
                };
                let ctx = self.loops.last_mut().unwrap();
                if is_break {
                    ctx.breaks = Some(merged);
                } else {
                    ctx.continues = Some(merged);
                }
                true
            }

            Stmt::Return(_) if self.const_block_vars.is_some() => {
                self.err(span, "a `const { }` block cannot `return`: it runs when the program is compiled")
                    .help("compute a value in a `const fn` and call it in the block");
                true
            }
            Stmt::Return(value) => {
                let ret = self.ret_ty;
                if let Some(v) = value {
                    if ret.base != Type::Void && !ret.is_unknown() {
                        self.return_marker(v, ret);
                    }
                    self.match_ret = Some(((v.1.start, v.1.end), ret));
                }
                match value {
                    None => {
                        if ret.base != Type::Void && !ret.is_unknown() {
                            self.err(span, format!("this function must return a value of type `{ret}`"));
                        }
                    }
                    Some(v) if ret.base == Type::Void => {
                        self.check_expr(v, None, Ctx::Read);
                        self.err(&v.1, "a `void` function cannot return a value");
                    }
                    Some(v) if ret.is_ref() => {
                        // `return this.values[i];` in a `mut i32 fn` (lent with `mut`).
                        let new = self.mut_arg || ret.is_copy();
                        let old = std::mem::replace(&mut self.mut_arg, new);
                        self.return_borrow(v, ret);
                        self.mut_arg = old;
                    }
                    Some(v) => {
                        // `return make();` in an `own T fn`: the signature already says `own`.
                        self.marker_optional = Some((v.1.start, v.1.end));
                        self.check_expr_expect(v, ret, Ctx::Return);
                        if carries_borrow(ret.base) {
                            let mut origins = self.take_origins();
                            origins.extend(self.carried(v));
                            self.returned_text(&origins, v, ret);
                        }
                    }
                }
                self.take_origins();
                self.check_clean_up(&|_| true);
                true
            }

            Stmt::Value(e) => self.arm_value(e, span),

            Stmt::Expr(e) => {
                let t = self.check_expr(e, None, Ctx::Read);
                self.take_origins();
                // `panic(...)` stops the program: nothing after it runs.
                if let Expr::Call(callee, _) = &e.0 {
                    if matches!(&callee.0, Expr::Var(n) if n == "panic" && self.lookup(n).is_none()) {
                        return true;
                    }
                }
                if matches!(t.base, Type::Result(_)) {
                    self.err(&e.1, "this may be an error, and the error is not handled")
                        .label(format!("`{t}` is ignored here"))
                        .help("handle it with `match (...) { Ok(v) => { ... } Err(e) => { ... } }`, pass it on with `try`, or use `.or(default)`");
                }
                false
            }

            Stmt::LetTuple { names, value } => {
                self.let_tuple(names, value);
                false
            }

            Stmt::Match { value, arms } => self.match_stmt(value, arms, span),

            Stmt::DerefAssign { target, value } => {
                if let Some(once) = self.compound_once(target, value) {
                    return self.check_stmt_inner(&once, span);
                }
                if let Some(open) = self.open_expr(target) {
                    return self.check_stmt_inner(&Stmt::DerefAssign { target: open, value: value.clone() }, span);
                }
                let t = self.deref_place_type(target, true);
                if t.is_unknown() {
                    self.check_expr(value, None, Ctx::Read);
                } else {
                    if let (Type::Ptr(_), Expr::Deref(p)) = (t.base, &target.0) {
                        if let Expr::Var(out) = &p.0 {
                            let v = self.lookup(out).map(|id| &self.vars[id]);
                            if v.is_some_and(|v| v.param.is_some() && !v.mutable && v.ty.base.amp().is_some()) {
                                self.local_address(out, value);
                            }
                        }
                    }
                    self.own_site(value);
                    self.check_expr_expect(value, t, Ctx::Own);
                    if self.behind_ref(&target.0) {
                        let text = match &target.0 {
                            Expr::Deref(p) => expr_text(&p.0).map(|p| format!("*{p}")),
                            e => expr_text(e),
                        };
                        self.literal_own_check(value, &format!("{} = {{}};", text.unwrap_or_else(|| "*r".to_string())));
                    }
                    self.own_lit_site = None;
                    if carries_borrow(t.base) {
                        // `*b = own Tok { text = s };`: `b` now borrows what the value borrows.
                        let mut origins = self.take_origins();
                        origins.extend(self.carried(value));
                        if self.behind_ref(&target.0) {
                            self.store_through_ref(target, origins, value);
                        } else if !origins.is_empty() {
                            let roots = self.changed_roots(target, &[]);
                            let origins = self.into_place(target, self.marks_for(t.base, origins));
                            self.store_in(&roots, origins, value);
                        }
                    }
                }
                self.take_origins();
                false
            }

            Stmt::Block(body) => self.check_block(body),

            Stmt::ConstBlock(body) => {
                // Runs when compiling: it changes nothing of the running program.
                let snap = self.snapshot();
                let prev_ctx = self.const_ctx.replace("a `const { }` block");
                let prev_vars = self.const_block_vars.replace(self.vars.len());
                let loops = std::mem::take(&mut self.loops);
                self.check_block(body);
                self.loops = loops;
                self.const_block_vars = prev_vars;
                self.const_ctx = prev_ctx;
                self.restore(&snap);
                false
            }

            Stmt::Unsafe(body) => {
                self.unsafe_depth += 1;
                let returns = self.check_block(body);
                self.unsafe_depth -= 1;
                returns
            }
        }
    }

    // ----- pointers -------------------------------------------------------

    /// `asm("...", in(reg) x, out(reg) y, const N)` (Rust's `asm!`).
    fn check_asm(&mut self, template: &Spanned<String>, operands: &[AsmOperand]) {
        if self.unsafe_depth == 0 {
            self.err(&template.1, "`asm` is only allowed inside `unsafe { ... }`")
                .help("the compiler cannot check what machine code does; wrap it in `unsafe { ... }`");
        }
        // `{0}`, `{}` (the next one), `{{` / `}}` for braces.
        let mut used = vec![false; operands.len()];
        let mut next = 0usize;
        let mut chars = template.0.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '{' if chars.peek() == Some(&'{') => {
                    chars.next();
                }
                '}' if chars.peek() == Some(&'}') => {
                    chars.next();
                }
                '{' => {
                    let mut inner = String::new();
                    let mut closed = false;
                    for c in chars.by_ref() {
                        if c == '}' {
                            closed = true;
                            break;
                        }
                        inner.push(c);
                    }
                    let i = if inner.is_empty() {
                        next += 1;
                        Some(next - 1)
                    } else {
                        inner.parse::<usize>().ok()
                    };
                    match i {
                        Some(i) if closed && i < operands.len() => {
                            used[i] = true;
                            if operands[i].reg.is_some() {
                                self.err(&template.1, format!("operand {i} names its register (`\"{}\"`), so it is not written in the text", operands[i].reg.as_ref().unwrap()));
                            }
                        }
                        _ if !closed => {
                            self.err(&template.1, "`{` without `}` in the assembler text").help("write `{{` for a `{` character");
                        }
                        Some(i) => {
                            self.err(&template.1, format!("there is no operand {i} (operands are counted from 0)"));
                        }
                        None => {
                            self.err(&template.1, format!("`{{{inner}}}` is not an operand: write `{{0}}`, `{{1}}`, ... or `{{}}`"));
                        }
                    }
                }
                '}' => {
                    self.err(&template.1, "`}` without `{` in the assembler text").help("write `}}` for a `}` character");
                }
                _ => {}
            }
        }
        for (i, o) in operands.iter().enumerate() {
            if o.reg.is_none() && !used[i] {
                self.err(&o.value.1, format!("operand {i} is not used in the assembler text")).help(format!("write `{{{i}}}` where it goes"));
            }
            let ty = match o.dir {
                AsmDir::Const => {
                    let t = self.check_expr(&o.value, None, Ctx::Read);
                    if !t.is_unknown() && !t.base.is_int() {
                        self.err(&o.value.1, format!("`const` in `asm` needs a whole number, not `{t}`"));
                    }
                    continue;
                }
                AsmDir::In => Some(self.check_expr(&o.value, amp_as_ptr(&o.value), Ctx::Read).base),
                AsmDir::InOut | AsmDir::Out | AsmDir::LateOut => {
                    let place = o.place.as_ref().unwrap();
                    if o.dir == AsmDir::InOut {
                        self.check_expr(&o.value, None, Ctx::Read);
                    }
                    self.asm_out = true;
                    self.asm_out_ty = None;
                    let value = (Expr::Undefined, o.value.1.clone());
                    if place.is_plain_var() {
                        self.assign_var(&place.root, &value);
                    } else {
                        self.assign_field(place, &value);
                    }
                    self.take_origins();
                    self.asm_out = false;
                    self.asm_out_ty.take()
                }
            };
            if let Some(t) = ty {
                let ok = t == Type::Unknown || t.is_int() || t.is_float() || matches!(t, Type::Ptr(_)) || matches!(t, Type::Func(id) if crate::types::fn_is_c(id));
                if !ok {
                    self.err(&o.value.1, format!("a register holds a number or a pointer, not `{}`", Ty::value(t)))
                        .help("pass a pointer to the value instead (`in(reg) &x`)");
                }
            }
        }
    }

    /// `*p` is allowed only inside `unsafe { ... }`.
    fn require_unsafe(&mut self, span: &Span) {
        if self.unsafe_depth == 0 && self.raw_deref != Some((span.start, span.end)) {
            self.err(span, "reading or writing through a pointer (`*`) is only allowed inside `unsafe { ... }`")
                .label("outside of `unsafe`")
                .help("wrap the code in `unsafe { ... }`: the compiler cannot check that the pointer still points to a live value, so you take care of it");
        }
    }

    /// The pointer type of `p` in `*p`; reports a value that is not a pointer.
    fn deref_ptr(&mut self, p: &Spanned<Expr>, star_span: &Span) -> Option<(Type, bool)> {
        let t = match self.deref_peeked.take() {
            Some(t) => t,
            None => {
                let t = self.check_expr(p, None, Ctx::Read);
                self.take_origins();
                t
            }
        };
        if t.is_unknown() {
            return None;
        }
        let Some(info) = t.base.ptr() else {
            let what = expr_text(&p.0).map(|n| format!("`{n}`")).unwrap_or("this value".to_string());
            self.err(star_span, format!("`*` reads through a pointer, but {what} is `{t}`, not a pointer"))
                .help("a borrowed value is used directly, like any other variable; a borrow of a number is made with `&x`, a pointer with `&raw const x`");
            return None;
        };
        self.require_unsafe(star_span);
        Some(info)
    }

    /// The type of a place reached through a pointer (`*p`, `(*p).x`, `(*p)[i]`).
    /// With `write`, the pointer must allow writing.
    fn deref_place_type(&mut self, e: &Spanned<Expr>, write: bool) -> Ty {
        let part = self.enter_part(e);
        let t = self.deref_place_type_in(e, write);
        self.leave_part(part);
        t
    }

    fn deref_place_type_in(&mut self, e: &Spanned<Expr>, write: bool) -> Ty {
        match &e.0 {
            Expr::Deref(p) => {
                if let Some(t) = self.deref_wrapper(p, &e.1, write) {
                    return t;
                }
                let Some((elem, writable)) = self.deref_ptr(p, &e.1) else {
                    return Ty::unknown();
                };
                if write && !writable {
                    let name = expr_text(&p.0).unwrap_or("p".to_string());
                    let wanted = crate::types::intern_ptr(elem, true);
                    let help = match self.lookup(&name).map(|id| self.vars[id].param) {
                        Some(Some(_)) if self.lookup(&name).is_some_and(|id| self.vars[id].mutable) => format!(
                            "the `mut` in front only lets `{name}` itself move; to write the data, the type must be `*mut` too: `mut {wanted} {name}`"
                        ),
                        Some(Some(_)) => format!("declare the parameter as `{wanted} {name}` to write through it"),
                        Some(None) => format!(
                            "declare it as `{wanted} {name} = &mut x;` (or just `{name} := &mut x;`) to write through it; the variable `x` must be `mut`"
                        ),
                        None => format!("use a pointer of type `{wanted}`, made with `&mut x`"),
                    };
                    self.err(&e.1, format!("cannot write through `{name}`: it is a read-only pointer `{}`", crate::types::intern_ptr(elem, false)))
                        .help(help);
                }
                Ty::value(elem)
            }
            Expr::Field { base, field } => {
                let bt = self.deref_place_type(base, write);
                if bt.is_unknown() {
                    return bt;
                }
                self.member_or_err(bt, field).map(|t| Ty::value(t.base)).unwrap_or(Ty::unknown())
            }
            Expr::Index { base, index } => {
                let bt = self.deref_place_type(base, write);
                if bt.is_unknown() {
                    self.check_index_value(index);
                    return bt;
                }
                self.check_index(bt, index).unwrap_or(Ty::unknown())
            }
            _ => {
                self.check_expr(e, None, Ctx::Read);
                Ty::unknown()
            }
        }
    }

    /// Whether `e` is a place behind a raw pointer (`*p`, `(*this.mutex).value`),
    /// not behind a wrapper with `Deref`.
    fn behind_raw_ptr(&mut self, e: &Expr) -> bool {
        let Some(p) = deref_root(e).cloned() else { return false };
        self.is_raw_ptr(&p)
    }

    /// Whether the expression is a raw pointer (its errors are reported elsewhere).
    fn is_raw_ptr(&mut self, p: &Spanned<Expr>) -> bool {
        let quiet = std::mem::replace(&mut self.peek_quiet, true);
        let t = self.peek_type_in(p, Ctx::Read);
        self.peek_quiet = quiet;
        t.base.ptr().is_some()
    }

    /// The variable a raw pointer comes from: `this` for `this.data + i`,
    /// `(*this.next).data`, `(*const u8)this.data`.
    fn raw_ptr_root(&self, p: &Expr) -> Option<usize> {
        match p {
            Expr::Var(n) => self.lookup(n),
            Expr::Field { base, .. } | Expr::Index { base, .. } => self.raw_ptr_root(&base.0),
            Expr::Binary(l, BinOp::Add | BinOp::Sub, _) => self.raw_ptr_root(&l.0),
            Expr::Deref(i) | Expr::PtrCast { inner: i, .. } | Expr::AddrOf { inner: i, .. } => self.raw_ptr_root(&i.0),
            Expr::MethodCall { recv, path: false, .. } => self.raw_ptr_root(&recv.0),
            _ => None,
        }
    }

    /// Inside `unsafe`, a value reached through a raw pointer may be borrowed
    /// (and returned): the borrow counts as a borrow of the variable the
    /// pointer comes from (`return (*this.mutex).value;` borrows `this`). `None`
    /// when `e` is not such a place.
    fn unsafe_ptr_borrow(&mut self, e: &Expr, t: Ty, mutable: bool, span: &Span) -> Option<(Ty, Vec<Origin>)> {
        if self.unsafe_depth == 0 || t.is_unknown() || !self.behind_raw_ptr(e) {
            return None;
        }
        let packed = self.packed_expr(e);
        self.unaligned(packed, t.base, span, "borrow this value");
        self.borrows.insert((span.start, span.end), ());
        let p = deref_root(e).cloned()?;
        let origins = self.ptr_origins(&p.0, mutable, span);
        let reference = if mutable { RefKind::Mut } else { RefKind::Shared };
        Some((Ty { base: t.base, reference }, origins))
    }

    /// What a borrow made through the raw pointer `p` borrows: the variable the
    /// pointer comes from. In a function whose result has a lifetime written in
    /// the signature (`&'static u8[] fn rom()`), that lifetime holds and the
    /// author of the `unsafe` code answers for it, like in Rust.
    fn ptr_origins(&mut self, p: &Expr, mutable: bool, span: &Span) -> Vec<Origin> {
        let root = self.raw_ptr_root(p);
        if let Some(root) = root {
            self.access(root, Access::Read, span);
        }
        if self.ret_named.is_some() {
            return Vec::new();
        }
        let Some(root) = root else {
            self.err(span, "it is not known what this borrow through a pointer borrows from")
                .label("the pointer does not come from a variable")
                .help("write how long the result lives in the signature, e.g. `&'static u8[] fn rom()`, or keep the pointer in a variable first: the borrow then lasts at most as long as the variable");
            return Vec::new();
        };
        if self.vars[root].ty.is_ref() {
            self.origins_of(root)
        } else {
            vec![Origin::Local { target: root, part: Vec::new(), mutable, span: span.clone(), reborrow: false, lt: None }]
        }
    }

    /// `p[a..<b]` on a raw pointer (in `unsafe`): the values from `p + a` up to
    /// `p + b` as a slice (Rust's `slice::from_raw_parts`).
    fn ptr_slice(&mut self, base: &Spanned<Expr>, lo: &Spanned<Expr>, hi: &Spanned<Expr>, mutable: bool, span: &Span) -> (Ty, Vec<Origin>) {
        let t = self.check_expr(base, None, Ctx::Read);
        self.take_origins();
        if has_dollar(&lo.0) || has_dollar(&hi.0) {
            self.err(span, "`$` cannot be used here: a pointer does not know how many values follow it")
                .help("write the number of values: `p[0..<count]`");
            return unknown();
        }
        self.check_index_value(lo);
        self.check_index_value(hi);
        let Some((elem, writable)) = t.base.ptr() else { return unknown() };
        if self.unsafe_depth == 0 {
            self.err(span, "making a slice from a pointer is only allowed inside `unsafe { ... }`")
                .label("outside of `unsafe`")
                .help("wrap the code in `unsafe { ... }`: the compiler cannot check that so many values really are there, so you take care of it");
        }
        if elem == Type::Void {
            self.err(&base.1, "a slice needs a pointer to values of a known type, this is a pointer to `void`")
                .help("cast it first: `((*const u8)p)[0..<n]`");
            return unknown();
        }
        if mutable && !writable {
            self.err(&base.1, format!("cannot lend these values for changing: `{}` is a read-only pointer", t.base))
                .help(format!("use a pointer of type `{}`", intern_ptr(elem, true)));
        }
        self.ptr_slices.insert((base.1.start, base.1.end));
        let origins = self.ptr_origins(&base.0, mutable, span);
        let reference = if mutable { RefKind::Mut } else { RefKind::Shared };
        (Ty { base: intern_slice(elem), reference }, origins)
    }

    /// A value behind a pointer read where it would be kept (borrowed or moved).
    fn deref_keep_err(&mut self, span: &Span, t: Ty) {
        self.err(span, format!("a `{t}` behind a pointer cannot be borrowed or given away"))
            .label("the compiler does not know how long it lives")
            .help("make your own copy, e.g. `own (*p).copy()`, or read it directly where it is needed");
    }

    /// `&x`, `&mut x`, `&a[i]`, `&p.pos`, `&(*q).x`
    /// With `raw` (`&raw const x`, `&raw mut x`) like Rust: also in a packed
    /// struct; a `static mut` and `*p` need no `unsafe`, as nothing is read.
    /// Without `raw` it is a borrow (`&i32`, `&mut i32`) as in Rust; where a raw
    /// pointer is expected (`*const i32 p = &a;`), it becomes one at once.
    fn addr_of(&mut self, mutable: bool, raw: bool, inner: &Spanned<Expr>, span: &Span, expected: Option<Type>) -> (Ty, Vec<Origin>) {
        self.lent_carried.remove(&(span.start, span.end));
        let borrow = !std::mem::take(&mut self.want_ptr) && !raw && expected.is_none_or(|t| t.ptr().is_none());
        let amp = match (raw, mutable) {
            (false, false) => "&",
            (false, true) => "&mut",
            (true, false) => "&raw const",
            (true, true) => "&raw mut",
        };
        if is_deref_place(&inner.0) {
            self.raw_deref = (raw && matches!(inner.0, Expr::Deref(_))).then(|| (inner.1.start, inner.1.end));
            let t = self.deref_place_type(inner, mutable);
            self.raw_deref = None;
            if t.is_unknown() {
                return unknown();
            }
            if !raw {
                let packed = self.packed_expr(&inner.0);
                self.unaligned(packed, t.base, span, &format!("take the address of this place with `{amp}`"));
            }
            if borrow {
                let origins = if self.behind_ref(&inner.0) {
                    self.ref_borrow(inner, t, mutable, &inner.1).1
                } else if let Some(pl) = self.expr_place(&inner.0) {
                    // `&*b` on a wrapper with `Deref`: a borrow of the wrapper.
                    self.root_origins(&pl, mutable, span)
                } else {
                    let p = deref_root(&inner.0).cloned();
                    p.map(|p| self.ptr_origins(&p.0, mutable, span)).unwrap_or_default()
                };
                return self.new_ref(t.base, mutable, span, origins);
            }
            return plain(intern_ptr(t.base, mutable));
        }
        if let Some(open) = expr_to_place(inner).and_then(|p| self.open_place(&p)) {
            // `&r.x` through a borrow: `&(*r).x`.
            let expected = if borrow { None } else { Some(intern_ptr(Type::Void, false)) };
            return self.addr_of(mutable, raw, &open, span, expected);
        }
        if borrow && self.no_place(inner) {
            return self.amp_temp(mutable, inner, span, expected);
        }
        let Some(place) = expr_to_place(inner) else {
            self.check_expr(inner, None, Ctx::Read);
            self.take_origins();
            self.err(span, format!("`{amp}` needs a variable, a field or an array element"))
                .label("this value is not stored anywhere")
                .help("store the value in a variable first, then take its address: `tmp := ...; p := &tmp;`");
            return unknown();
        };
        if let Some(id) = self.lookup(&place.root.0) {
            if self.vars[id].global == Some(GlobalKind::Const) && !self.behind_const(id, &place) {
                self.err(span, format!("`{}` is a `const`, so it has no address", place.root.0))
                    .help("a `const` is put in at every use; declare a `static` to store the value once and take its address");
                return unknown();
            }
            // Like Rust 2024: a `static mut` can change at any time, so only `&raw`.
            if !raw && self.vars[id].global == Some(GlobalKind::Mut) {
                let decl = self.vars[id].decl.clone();
                let text = place_string(&place);
                let gap = if mutable { " " } else { "" };
                self.err(span, format!("cannot take `{amp}{gap}{text}`: `{}` is a `static mut`", place.root.0))
                    .label("any function or thread can change it at any time")
                    .note(decl, "declared here")
                    .help(format!("write `&raw {} {text}`; it needs no `unsafe`, only using the pointer (`*p`) does", if mutable { "mut" } else { "const" }));
                return unknown();
            }
        }
        if borrow {
            return self.amp_place(&place, mutable, inner, span);
        }
        self.raw_place = raw;
        let info = self.resolve_place(&place);
        self.raw_place = false;
        let Some(info) = info else {
            return unknown();
        };
        if info.ty.is_unknown() {
            return unknown();
        }
        if !raw {
            let gap = if mutable { " " } else { "" };
            self.unaligned(info.packed, info.ty.base, span, &format!("take the address `{amp}{gap}{}`", place_string(&place)));
        }
        if matches!(info.ty.base, Type::Slice(_)) {
            self.err(span, format!("cannot take the address of a slice `{}`", info.ty.base))
                .help(format!("point to one of its elements instead, e.g. `{amp} {}[0]`", place_string(&place)));
            return unknown();
        }
        let raw_static = raw && self.vars[info.root].global == Some(GlobalKind::Mut);
        if mutable && !raw_static {
            let action = format!("take a writable address `{amp} {}`", place_string(&place));
            if !self.check_changeable(info.root, span, &action) {
                return plain(intern_ptr(info.ty.base, mutable));
            }
        }
        // Like Rust: making the pointer uses the variable, so it must not be
        // lent in a conflicting way now. The pointer itself is not tracked.
        self.access_part(info.root, &info.part, if mutable { Access::AddrMut } else { Access::Addr }, span);
        plain(intern_ptr(info.ty.base, mutable))
    }

    /// `(u32*)0x40021000` – an integer address as a pointer.
    fn ptr_cast(&mut self, ty: &Spanned<TypeExpr>, inner: &Spanned<Expr>, span: &Span) -> (Ty, Vec<Origin>) {
        let expected = match &inner.0 {
            Expr::AddrOf { .. } => Some(Ty::value(intern_ptr(Type::Void, false))),
            e => is_untyped_literal(e).then(|| Ty::value(Type::Usize)),
        };
        let from = self.check_expr(inner, expected, Ctx::Read);
        self.take_origins();
        let Some(to) = self.resolve_type(ty, false, false) else {
            return unknown();
        };
        if from.is_unknown() || to.is_unknown() {
            return (to, Vec::new());
        }
        if let (Some((fe, fw)), Some((te, tw))) = (from.base.ptr().or(from.base.amp()), to.base.ptr()) {
            // `(*const u8)p` – another type pointed to (safe, as in Rust).
            // Adding `mut` at any level turns read-only data into writable
            // data, so that needs `unsafe` (Rust allows it anywhere).
            let mut adds_mut = !fw && tw;
            let (mut a, mut b) = (fe, te);
            while let (Some((ae, aw)), Some((be, bw))) = (a.ptr(), b.ptr()) {
                adds_mut |= !aw && bw;
                (a, b) = (ae, be);
            }
            if adds_mut && self.unsafe_depth == 0 {
                self.err(span, format!("casting `{from}` to `{to}` makes read-only data writable, so it is allowed only inside `unsafe {{ ... }}`"))
                    .label("`const` becomes `mut` here")
                    .help("make the pointer with `&mut x` where the data may be written, or put the cast inside `unsafe { ... }` if you have checked that writing is fine");
            } else if adds_mut && !self.inner_mut_source(&inner.0, fe) {
                // Writing data that the program sees as read-only is allowed
                // only inside a type that says so with `impl InnerMut`.
                self.err(span, format!("casting `{from}` to `{to}` makes read-only data writable, but it is not inside a type with `InnerMut`"))
                    .label("`const` becomes `mut` here")
                    .help("only the data of a type with `impl InnerMut for ...` may change through a read-only borrow; take the pointer with `&mut x` from a `mut` place instead");
            }
            if fe != te {
                self.ptr_retypes.insert((span.start, span.end), (fe, te));
                for t in [fe, te] {
                    self.type_names.entry(t).or_insert_with(|| t.to_string());
                }
                if let Type::Array(id) = fe {
                    let (elem, len) = array_info(id);
                    if elem == te {
                        let n = match crate::types::len_param(len) {
                            Some(c) => ConstArg::Param(crate::types::const_param(c).0),
                            None => ConstArg::Value(len as i128),
                        };
                        self.ptr_elems.insert((span.start, span.end), n);
                    }
                }
            }
        } else if !from.base.is_int() {
            self.err(span, format!("cannot cast `{from}` to `{to}`"))
                .label("only an integer address can be turned into a pointer");
        }
        let size = to.base.ptr().and_then(|(e, _)| e.byte_size()).unwrap_or(0);
        self.ptr_sizes.insert((span.start, span.end), size);
        (to, Vec::new())
    }

    /// Whether a pointer made by this expression points into a value of a
    /// type with `impl InnerMut` (`&this.value` inside `OnceLock`), or to
    /// such a value itself: only then may a cast add `mut` (in `unsafe`).
    fn inner_mut_source(&self, e: &Expr, pointee: Type) -> bool {
        if let Expr::AddrOf { inner, .. } = e {
            let mut found = false;
            self.inner_mut_place(&inner.0, &mut found);
            if found {
                return true;
            }
        }
        let mut t = pointee;
        while let Some((elem, _)) = t.ptr() {
            t = elem;
        }
        self.has_interior_mut(t)
    }

    /// The type of a place like `this.value` or `(*this.mutex).value`;
    /// `found` is set when a value on the way has `impl InnerMut`.
    fn inner_mut_place(&self, e: &Expr, found: &mut bool) -> Option<Type> {
        let t = match e {
            Expr::Var(n) => self.vars[self.lookup(n)?].ty.base,
            Expr::Field { base, field } => {
                let b = behind_refs(self.inner_mut_place(&base.0, found)?);
                self.member_of(b, field)?.base
            }
            Expr::Index { base, .. } => {
                let b = behind_refs(self.inner_mut_place(&base.0, found)?);
                b.elem().or_else(|| self.cached_view(b))?
            }
            Expr::Deref(p) => {
                let b = self.inner_mut_place(&p.0, found)?;
                match b.ptr().or(b.amp()) {
                    Some((elem, _)) => elem,
                    None => {
                        let Type::Struct(sid) = b else { return None };
                        self.deref_cache.get(&sid).copied().flatten()?
                    }
                }
            }
            _ => return None,
        };
        if crate::types::has_impl(behind_refs(t), "std::core::InnerMut") {
            *found = true;
        }
        Some(t)
    }

    /// Both states combined (as after an `if` without `else`).
    fn merge_snapshots(&mut self, a: &Snapshot, b: &Snapshot) -> Snapshot {
        let current = self.snapshot();
        self.restore(a);
        self.merge_with(b);
        let merged = self.snapshot();
        self.restore(&current);
        merged
    }

    /// `while`, `do ... while` (`cond_after`) and `for` (with `step`; no
    /// condition = runs until `break`). Returns `true` when the code after the
    /// loop can never run (an endless loop without `break`).
    fn check_loop(
        &mut self,
        cond: Option<&Spanned<Expr>>,
        body: &Block,
        step: &[Spanned<Stmt>],
        cond_after: bool,
        each: Option<EachVar>,
    ) -> bool {
        let endless = each.is_none() && cond.is_none_or(|c| matches!(c.0, Expr::Bool(true)));
        let mut head = self.snapshot();
        let mut exit: Option<Snapshot> = None;
        // Check the loop once more when the first round changed what is moved
        // or borrowed: the next round starts in that state.
        for _ in 0..2 {
            self.restore(&head);
            let mut at_cond = None;
            if !cond_after {
                if let Some(c) = cond {
                    self.in_loop_head(|k| k.check_expr_expect(c, Ty::value(Type::Bool), Ctx::Read));
                }
                at_cond = Some(self.snapshot());
            }
            self.loops.push(LoopCtx {
                breaks: None,
                continues: None,
                body_vars: self.vars.len(),
            });
            if let Some(each) = each {
                self.scopes.push(HashMap::default());
                self.in_loop_head(|k| k.declare_each(each));
            }
            let ends = self.check_block(body);
            if each.is_some() {
                self.leave_scope();
            }
            let ctx = self.loops.pop().unwrap();

            // The end of the body and every `continue` lead to the step / condition.
            let mut next = if ends { None } else { Some(self.snapshot()) };
            if let Some(c) = &ctx.continues {
                next = Some(match next {
                    None => self.restore_and_snapshot(c),
                    Some(n) => self.merge_snapshots(&n, c),
                });
            }
            let mut back = None;
            if let Some(n) = next {
                self.restore(&n);
                for (s, sp) in step {
                    self.expire_loans(sp);
                    self.in_loop_head(|k| k.check_stmt(s, sp));
                }
                if cond_after {
                    if let Some(c) = cond {
                        self.in_loop_head(|k| k.check_expr_expect(c, Ty::value(Type::Bool), Ctx::Read));
                    }
                    at_cond = Some(self.snapshot());
                }
                back = Some(self.snapshot());
            }

            // The loop ends when the condition is false, or at a `break`.
            let by_cond = if endless { None } else { at_cond };
            exit = match (by_cond, ctx.breaks) {
                (None, None) => None,
                (Some(a), None) | (None, Some(a)) => Some(a),
                (Some(a), Some(b)) => Some(self.merge_snapshots(&a, &b)),
            };

            let Some(back) = back else { break };
            self.restore(&head);
            self.merge_with(&back);
            if !self.differs_from(&head) {
                break;
            }
            head = self.snapshot();
        }
        match exit {
            Some(e) => {
                self.restore(&e);
                false
            }
            None => true,
        }
    }

    /// Checks the condition or the step of a loop: a `break` in it (in an arm of a `match`)
    /// belongs to no loop, like in Rust.
    fn in_loop_head<T>(&mut self, check: impl FnOnce(&mut Self) -> T) -> T {
        let loops = std::mem::take(&mut self.loops);
        let head = std::mem::replace(&mut self.loop_head, true);
        let t = check(self);
        self.loop_head = head;
        self.loops = loops;
        t
    }

    /// Declares the variable of a `foreach` loop for one round. The array is
    /// borrowed anew in every round: the element `x` holds the borrow.
    fn declare_each(&mut self, each: EachVar) {
        let (var, ty, origins, through) = match each {
            EachVar::Range { var, ty } => (var, ty, Vec::new(), false),
            EachVar::Pack { mutable, var, iter } => {
                let Expr::Var(name) = &iter.0 else { unreachable!() };
                let pid = self.lookup(name).unwrap();
                let pmode = self.vars[pid].param.unwrap_or(Mode::Read);
                if mutable && pmode != Mode::Mut {
                    self.err(&var.1, format!("`foreach (mut ...)` changes the values, but `{name}` only reads them"))
                        .help(format!("declare the parameter `mut {} {name}`", "Args..."));
                }
                // (a `const { }` block goes through the types only)
                let in_const = self.const_block_vars.take();
                let (t, origins) = if mutable && pmode == Mode::Mut {
                    let place = expr_to_place(iter).unwrap();
                    self.mut_ref(&place, &iter.1, Ctx::Bind)
                } else {
                    let (t, o) = self.use_var(name, &iter.1, Ctx::Bind);
                    let t = if t.reference == RefKind::Mut { Ty { base: t.base, reference: RefKind::Shared } } else { t };
                    (t, o)
                };
                self.const_block_vars = in_const;
                let through = t.is_ref();
                (var, t, origins, through)
            }
            EachVar::Items { mutable: false, var, iter } => {
                let t = self.check_expr(iter, None, Ctx::Bind);
                let origins = self.take_origins();
                let elem = match self.view_elem(t.base) {
                    Some(e) => Some(e),
                    None => match self.iter_elem(t.base, &iter.1) {
                        Some(e) => {
                            self.iter_calls.insert((iter.1.start, iter.1.end));
                            Some(e)
                        }
                        None => None,
                    },
                };
                match elem {
                    // Copies of the elements: nothing stays borrowed (but borrowed text in them does).
                    Some(elem) if Ty::value(elem).is_copy() => {
                        let kept = if carries_borrow(elem) { self.carried(iter) } else { Vec::new() };
                        (var, Ty::value(elem), kept, false)
                    }
                    Some(elem) => {
                        let ty = Ty {
                            base: elem,
                            reference: RefKind::Shared,
                        };
                        let mut origins = origins;
                        if carries_borrow(elem) {
                            // The element also gives what it holds itself (`w := l[0];`).
                            origins.extend(self.carried(iter));
                        }
                        (var, ty, origins, true)
                    }
                    None => {
                        self.not_iterable(t, iter);
                        (var, Ty::unknown(), Vec::new(), false)
                    }
                }
            }
            EachVar::Items { mutable: true, var, iter } => {
                let pt = self.peek_type(iter);
                if self.view_elem(pt.base).is_none() && self.iter_elem(pt.base, &iter.1).is_some() {
                    self.err(&iter.1, format!("`foreach (mut ...)` changes the elements, but `{}` only gives copies of them through `iter()`", pt.base))
                        .help(format!("write `foreach ({} in ...)` to read them", var.0));
                    let id = self.declare(var, Ty::unknown(), false);
                    self.vars[id].loop_var = true;
                    return;
                }
                let (t, origins) = match (expr_to_place(iter), &iter.0) {
                    (Some(place), _) => self.mut_ref(&place, &iter.1, Ctx::Bind),
                    (None, Expr::Slice { .. }) => {
                        let mut e = iter.clone();
                        if let Expr::Slice { mutable, .. } = &mut e.0 {
                            *mutable = true;
                        }
                        let t = self.check_expr(&e, None, Ctx::Bind);
                        (t, self.take_origins())
                    }
                    (None, Expr::Deref(r)) if matches!(self.peek_type(r).base, Type::Ref(_)) => {
                        // `foreach (mut x in *r)`: what `r` borrows.
                        let lent = (Expr::MutOf(Box::new(iter.clone())), iter.1.clone());
                        let t = self.check_expr(&lent, None, Ctx::Bind);
                        (t, self.take_origins())
                    }
                    _ => {
                        let t = self.check_expr(iter, None, Ctx::Read);
                        self.take_origins();
                        if !t.is_unknown() {
                            self.err(&iter.1, "`foreach (mut ...)` changes the elements, so it needs an array variable or a slice")
                                .help(format!("store the array in a `mut` variable and write `foreach (mut {} in name)`", var.0));
                        }
                        (Ty::unknown(), Vec::new())
                    }
                };
                match self.view_elem(t.base) {
                    Some(elem) => {
                        let ty = Ty {
                            base: elem,
                            reference: RefKind::Mut,
                        };
                        let mut origins = origins;
                        if carries_borrow(elem) {
                            origins.extend(self.carried(iter));
                        }
                        (var, ty, origins, true)
                    }
                    None => {
                        self.not_iterable(t, iter);
                        (var, Ty::unknown(), Vec::new(), false)
                    }
                }
            }
        };
        let id = self.declare(var, ty, false);
        if self.const_block_vars.is_some() && matches!(each, EachVar::Pack { .. }) {
            self.const_pack_items.insert(id);
        }
        self.vars[id].loop_var = matches!(each, EachVar::Items { .. } | EachVar::Pack { .. });
        if ty.reference == RefKind::Mut {
            // Like a `mut` parameter: `x = v` writes into the array.
            self.vars[id].param = Some(Mode::Mut);
        }
        if through {
            self.borrows.insert((var.1.start, var.1.end), ());
        }
        self.hold(id, origins);
    }

    /// `foreach` over an `Iterator` (also through `Iterable::iter()`): whether
    /// `iter()` is called and whether the iterator is a copy value.
    fn foreach_iterator(&mut self, e: &Spanned<Expr>) -> Option<(bool, bool)> {
        let t = match &e.0 {
            Expr::MutRef(p) => self.peek_type(&p.to_expr()),
            Expr::MutOf(i) | Expr::Own(i) => self.peek_type(i),
            _ => self.peek_type(e),
        };
        let (_, via) = self.loop_iterator(t.base)?;
        Some((via, Ty::value(t.base).is_copy()))
    }

    fn not_iterable(&mut self, t: Ty, iter: &Spanned<Expr>) {
        if t.is_unknown() {
            return;
        }
        let e = self.err(&iter.1, format!("`foreach` goes through arrays, slices and iterators, this is `{t}`"));
        if t.base.is_int() {
            e.help("for numbers use a range: `foreach (i in 0..<n)`");
        } else if matches!(t.base, Type::Struct(_) | Type::Enum(_)) {
            e.help(format!("give `{t}` the trait `Iterator` (`next()` gives the values), `Sliceable` (its elements are a slice) or `Iterable` (`iter()` gives something to go through)"));
        }
    }

    fn restore_and_snapshot(&mut self, s: &Snapshot) -> Snapshot {
        self.restore(s);
        self.snapshot()
    }

    /// `q, r := value;` – takes an owned tuple apart into new variables.
    fn let_tuple(&mut self, names: &[(bool, Spanned<String>)], value: &Spanned<Expr>) {
        let t = self.check_expr(value, None, Ctx::Own);
        self.take_origins();
        let elems: Vec<Ty> = match t.base {
            Type::Tuple(id) => tuple_elems(id).into_iter().map(Ty::value).collect(),
            Type::Unknown => vec![Ty::unknown(); names.len()],
            _ => {
                self.err(&value.1, format!("only a tuple can be taken apart into {} variables, this is `{t}`", names.len()))
                    .help("e.g. `q, r := divmod(7, 2);` where `divmod` returns `(i32, i32)`");
                vec![Ty::unknown(); names.len()]
            }
        };
        if elems.len() != names.len() {
            self.err(&value.1, format!("the tuple has {} elements, but {} names are given", elems.len(), names.len()))
                .help("write one name for every element; use `_` for the ones you do not need");
        }
        for (i, (mutable, name)) in names.iter().enumerate() {
            if name.0 == "_" {
                continue;
            }
            let ty = elems.get(i).copied().unwrap_or(Ty::unknown());
            let id = self.declare(name, ty, *mutable);
            if carries_borrow(ty.base) {
                let origins = self.carried(value);
                self.hold(id, origins);
            }
        }
    }

    /// The value of `match`, `try` and `.or()`: an owned `Result` that is used up.
    /// A local variable that owns it is given away implicitly.
    fn consume(&mut self, e: &Spanned<Expr>, what: &str) -> Ty {
        self.consume_as(e, what, None)
    }

    /// `consume` of a value whose type the place around it says.
    fn consume_as(&mut self, e: &Spanned<Expr>, what: &str, expected: Option<Ty>) -> Ty {
        if let Expr::Var(name) = &e.0 {
            if let Some(id) = self.lookup(name) {
                let ty = self.vars[id].ty;
                let base = Ty::value(ty.base);
                if !self.check_not_moved(id, &e.1) {
                    return Ty::unknown();
                }
                if base.is_copy() || self.vars[id].global == Some(GlobalKind::Const) {
                    self.access(id, Access::Read, &e.1);
                    return base;
                }
                if self.vars[id].global.is_some() {
                    self.global_give_away(id, &e.1);
                    return base;
                }
                if ty.is_ref() {
                    self.err(&e.1, format!("`{name}` is only borrowed, but {what} uses the value up"))
                        .label(format!("`{name}` belongs to someone else"))
                        .help(format!("use a copy: `own {name}.copy()`"));
                    return base;
                }
                self.access(id, Access::Move, &e.1);
                self.states[id] = VarState::Moved(e.1.clone());
                self.moves.insert((e.1.start, e.1.end));
                return base;
            }
        }
        self.marker_optional = Some((e.1.start, e.1.end));
        let t = self.check_expr(e, expected, Ctx::Own);
        self.take_origins();
        t
    }

    /// `match (value) { Ok(v) => { ... } Err(e) => { ... } }`, or a `match` on an enum.
    fn match_stmt(&mut self, value: &Spanned<Expr>, arms: &[MatchArm], span: &Span) -> bool {
        if let Some(open) = self.value_behind(value) {
            // `match (r)` on a borrow: `match (*r)`, like Rust.
            return self.match_stmt(&open, arms, span);
        }
        self.marker_optional = Some((value.1.start, value.1.end));
        let mut vt = self.peek_type_in(value, Ctx::Bind).base;
        if let (Type::Unknown, Expr::MutRef(p)) = (vt, &value.0) {
            // `match (mut e)` that cannot lend `e` for changing: still a `match`
            // on the enum (`match_enum` reports why).
            let errors = self.errors.len();
            if let Some(info) = self.resolve_place(p) {
                vt = info.ty.base;
            }
            self.errors.truncate(errors);
        }
        if let (Type::Unknown, Some(info)) = (vt, self.expr_place(&value.0)) {
            // The same for a value that cannot be lent for reading (in a packed struct).
            vt = info.ty.base;
        }
        if let Type::Enum(id) = vt {
            return self.match_enum(value, arms, span, id);
        }
        let t = self.consume(value, "`match`");
        let (ok, err) = match t.base {
            Type::Result(id) => {
                let (ok, err) = result_types(id);
                (Ty::value(ok), Ty::value(err))
            }
            Type::Unknown => (Ty::unknown(), Ty::unknown()),
            _ => {
                self.err(&value.1, format!("`match` works on `Result` values, this is `{t}`"))
                    .help("use `if` to compare values");
                (Ty::unknown(), Ty::unknown())
            }
        };
        if crate::complete::active() && !t.is_unknown() {
            let case = |name: &str, t: Ty| VariantInfo { name: name.to_string(), kind: VKind::Tuple(vec![t]), value: 0 };
            self.note_arms(&[case("Ok", ok), case("Err", err)], arms);
        }
        let mut seen: HashMap<String, Span> = HashMap::default();
        for pat in arms.iter().flat_map(|a| &a.pats) {
            let p = &pat.name;
            if let Some(en) = &pat.enum_name {
                self.err(&en.1, format!("`{}` is not an enum here: the value is a `Result`", en.0))
                    .help("a `Result` has two cases: `Ok(value)` and `Err(error)`");
            } else if p.0 != "Ok" && p.0 != "Err" {
                self.err(&p.1, format!("unknown case `{}`", p.0))
                    .help("a `Result` has two cases: `Ok(value)` and `Err(error)`");
            } else if let Some(first) = seen.get(&p.0).cloned() {
                self.err(&p.1, format!("case `{}` is handled twice", p.0))
                    .note(first, "first handled here");
            } else {
                seen.insert(p.0.clone(), p.1.clone());
            }
        }
        let missing: Vec<&str> = ["Ok", "Err"]
            .into_iter()
            .filter(|k| !seen.contains_key(*k))
            .collect();
        if !missing.is_empty() && !t.is_unknown() {
            let example = if missing.contains(&"Ok") { "Ok(value) => { ... }" } else { "Err(e) => { ... }" };
            self.err(span, format!("`match` must handle both `Ok` and `Err`, `{}` is missing", missing.join("`, `")))
                .help(format!("add `{example}`"));
        }

        for pat in arms.iter().flat_map(|a| &a.pats) {
            if !matches!(&pat.bindings, PatBinds::Tuple(names) if names.len() == 1) {
                let word = if pat.name.0 == "Err" { "Err(e)" } else { "Ok(value)" };
                self.err(&pat.name.1, format!("`{}` needs one name for its value", pat.name.0))
                    .help(format!("write `{word} => {{ ... }}` (use `_` for a value you do not need)"));
            }
        }
        self.run_arms(arms, span, &mut |c, pat| {
            let PatBinds::Tuple(names) = &pat.bindings else { return };
            let Some(name) = names.first().filter(|n| names.len() == 1 && n.0 != "_") else { return };
            let ty = if pat.name.0 == "Err" { err } else { ok };
            let id = c.declare(name, ty, false);
            if carries_borrow(ty.base) {
                let kept = c.carried(value);
                c.hold(id, kept);
            }
        })
    }

    /// Checks the bodies of the arms of the `match` at `span`: like `if`, every arm starts
    /// from the same state. `bind` declares the names of a pattern. Returns `true` when
    /// every arm leaves (`return`, `break`...).
    fn run_arms(&mut self, arms: &[MatchArm], span: &Span, bind: &mut dyn FnMut(&mut Self, &Pattern)) -> bool {
        let before = self.snapshot();
        let mut ends: Vec<Snapshot> = Vec::new();
        let mut all_return = !arms.is_empty();
        for arm in arms {
            let first_error = self.errors.len();
            let mut first: Option<(&Pattern, Vec<(String, Ty)>, usize)> = None;
            // `Circle(r) | Ball(r) => ...`: the body is checked with the names of each pattern.
            for way in arm.ways() {
                let pat = way[0];
                self.restore(&before);
                self.scopes.push(HashMap::default());
                bind(self, pat);
                let mut names: Vec<(String, Ty)> = self.scopes.last().unwrap().iter().map(|(n, &id)| (n.clone(), self.vars[id].ty)).collect();
                names.sort_by(|a, b| a.0.cmp(&b.0));
                let same = match &first {
                    Some((p, n, _)) => self.same_names_of(p, n, pat, &names),
                    None => true,
                };
                if !same {
                    // Reported; the body fits only the names of the first pattern.
                    self.leave_scope();
                    continue;
                }
                let errors = self.errors.len();
                let returns = self.check_block(&arm.body);
                self.leave_scope();
                self.arm_done(arm, span, returns);
                if first.is_some() {
                    // The same mistake in the body is reported once.
                    let new = self.errors.split_off(errors);
                    let old = first_error..errors;
                    let new: Vec<Diag> = new.into_iter().filter(|d| !self.errors[old.clone()].iter().any(|o| o.msg == d.msg && o.span == d.span)).collect();
                    self.errors.extend(new);
                } else {
                    first = Some((pat, names, errors));
                }
                if !returns {
                    ends.push(self.snapshot());
                }
                all_return &= returns;
            }
        }
        match ends.split_first() {
            None => self.restore(&before),
            Some((first, rest)) => {
                self.restore(first);
                for other in rest {
                    self.merge_with(other);
                }
            }
        }
        all_return
    }

    /// Whether two patterns of an arm (`A(x) | B(x)`) give the same names with the same
    /// types; reports a difference.
    fn same_names_of(&mut self, p: &Pattern, names: &[(String, Ty)], q: &Pattern, other: &[(String, Ty)]) -> bool {
        let lacks = |a: &[(String, Ty)], b: &[(String, Ty)]| a.iter().find(|x| !b.iter().any(|y| y.0 == x.0)).map(|x| x.0.clone());
        let missing = lacks(names, other).map(|n| (n, q, p)).or_else(|| lacks(other, names).map(|n| (n, p, q)));
        if let Some((n, without, with)) = missing {
            // (a pattern with a mistake reported already has no names)
            if !self.errors.iter().any(|d| d.span == without.name.1) {
                self.err(&without.name.1, format!("`{n}` is not given by the pattern `{}`", without.name.0))
                    .note(with.name.1.clone(), format!("`{}` gives `{n}`", with.name.0))
                    .help("every pattern of an arm must give the same names, because the arm uses them for all of them; or write two arms");
            }
            return false;
        }
        for ((n, a), (_, b)) in names.iter().zip(other) {
            if a != b && !a.is_unknown() && !b.is_unknown() {
                self.err(&q.name.1, format!("`{n}` has another type in the pattern `{}`", q.name.0))
                    .label(format!("here `{n}` is `{b}`"))
                    .note(p.name.1.clone(), format!("here `{n}` is `{a}`"))
                    .help("every pattern of an arm must give the same names with the same types; write two arms");
                return false;
            }
        }
        true
    }

    /// `match` on an enum. The value is lent to the arms: the names in a pattern
    /// read the data of the variant (copy types are copied). A new value (e.g.
    /// from a call) belongs to the arm, so its data is owned there.
    fn match_enum(&mut self, value: &Spanned<Expr>, arms: &[MatchArm], span: &Span, eid: usize) -> bool {
        self.marker_optional = Some((value.1.start, value.1.end));
        let t = self.check_expr(value, None, Ctx::Bind);
        let origins = self.take_origins();
        let borrowed = t.is_ref();
        let mut_match = matches!(value.0, Expr::MutOf(_) | Expr::MutRef(_)) && t.reference == RefKind::Mut;
        // A value only lent for reading (`Pick k` parameter, `v := x` borrow).
        let read_only_value = self.expr_place(&value.0).is_some_and(|p| self.vars[p.root].ty.reference == RefKind::Shared || self.read_borrow_part(&value.0).is_some());
        let ename = self.enums[&eid].name.clone();
        let variants = self.enums[&eid].variants.clone();
        self.note_arms(&variants, arms);
        let list = |vs: &[VariantInfo]| vs.iter().map(|v| format!("`{}`", v.name)).collect::<Vec<_>>().join(", ");

        let mut seen: HashMap<usize, Span> = HashMap::default();
        let mut wildcard: Option<Span> = None;
        // The names declared by every pattern (by its place), with their types.
        let mut pat_binds: HashMap<(usize, usize), Vec<(Spanned<String>, Ty, String)>> = HashMap::default();
        for pat in arms.iter().flat_map(|a| &a.pats) {
            let p = &pat.name;
            let mut binds = Vec::new();
            if let Some(w) = &wildcard {
                self.err(&p.1, "this case is never reached")
                    .note(w.clone(), "`_` above already handles every other case")
                    .help("move `_ => { ... }` to the end");
            }
            if let Some(en) = &pat.enum_name {
                if en.0 != ename {
                    self.err(&en.1, format!("this `match` is on `{ename}`, not on `{}`", en.0))
                        .help(format!("write `{ename}::{}`", p.0));
                }
            }
            if p.0 == "_" {
                if pat.enum_name.is_some() || !matches!(pat.bindings, PatBinds::None) {
                    self.err(&p.1, "`_` stands for every other case and has no data")
                        .help("write just `_ => { ... }`");
                }
                wildcard.get_or_insert(p.1.clone());
                continue;
            }
            let Some(vi) = variants.iter().position(|v| v.name == p.0) else {
                let e = self.err(&p.1, format!("enum `{ename}` has no variant `{}`", p.0));
                if p.0 == "Ok" || p.0 == "Err" {
                    e.label(format!("the value is a `{ename}`, not a `Result`"));
                }
                e.help(format!("its variants are {}", list(&variants)));
                continue;
            };
            if crate::defs::enabled() {
                crate::defs::record(&p.1, crate::defs::Target::Variant(self.base_type_name(Type::Enum(eid)), p.0.clone()));
            }
            if let Some(first) = seen.get(&vi).cloned() {
                self.err(&p.1, format!("variant `{}` is handled twice", p.0))
                    .note(first, "first handled here");
            } else {
                seen.insert(vi, p.1.clone());
            }
            let v = &variants[vi];
            let example = variant_example(&ename, v);
            match (&v.kind, &pat.bindings) {
                (_, PatBinds::None) => {}
                (VKind::Unit, _) => {
                    self.err(&p.1, format!("variant `{}` carries no data", p.0))
                        .help(format!("write `{ename}::{} => {{ ... }}`", p.0));
                }
                (VKind::Tuple(ts), PatBinds::Tuple(names)) => {
                    if ts.len() != names.len() {
                        self.err(&p.1, format!("`{}` carries {} value(s), but {} name(s) are given", p.0, ts.len(), names.len()))
                            .help(format!("write `{example} => {{ ... }}`; use `_` for values you do not need"));
                    }
                    for (i, (n, t)) in names.iter().zip(ts).enumerate() {
                        binds.push((n.clone(), *t, format!("{}.{i}", p.0)));
                    }
                }
                (VKind::Named(fs), PatBinds::Named(names)) => {
                    let mut used = HashSet::default();
                    for n in names {
                        if n.0 == "_" {
                            continue;
                        }
                        if !used.insert(n.0.clone()) {
                            self.err(&n.1, format!("field `{}` is named twice", n.0));
                            continue;
                        }
                        match fs.iter().find(|f| f.0 == n.0) {
                            Some(f) => binds.push((n.clone(), f.1, format!("{}.{}", p.0, f.0))),
                            None => {
                                let fields: Vec<String> = fs.iter().map(|f| format!("`{}`", f.0)).collect();
                                self.err(&n.1, format!("variant `{}` has no field `{}`", p.0, n.0))
                                    .help(format!("its fields are {}", fields.join(", ")));
                            }
                        }
                    }
                }
                (VKind::Tuple(_), PatBinds::Named(_)) => {
                    self.err(&p.1, format!("`{}` carries values in `( )`, not named fields", p.0))
                        .help(format!("write `{example} => {{ ... }}`"));
                }
                (VKind::Named(_), PatBinds::Tuple(_)) => {
                    self.err(&p.1, format!("`{}` has named fields, write them in `{{ }}`", p.0))
                        .help(format!("write `{example} => {{ ... }}`"));
                }
            }
            pat_binds.insert((p.1.start, p.1.end), binds);
        }
        if wildcard.is_none() {
            let missing: Vec<&VariantInfo> = variants
                .iter()
                .enumerate()
                .filter(|(i, _)| !seen.contains_key(i))
                .map(|(_, v)| v)
                .collect();
            if !missing.is_empty() && !t.is_unknown() {
                let names: Vec<String> = missing.iter().map(|v| format!("`{}`", v.name)).collect();
                self.err(span, format!("`match` must handle every variant of `{ename}`, missing: {}", names.join(", ")))
                    .help(format!(
                        "add `{} => {{ ... }}`{}, or `_ => {{ ... }}` for all the others",
                        variant_example(&ename, missing[0]),
                        if missing.len() > 1 { " (and the others)" } else { "" }
                    ));
            }
        }

        self.run_arms(arms, span, &mut |c, pat| {
            for (name, ty, field) in pat_binds.get(&(pat.name.1.start, pat.name.1.end)).cloned().unwrap_or_default() {
                if name.0 == "_" {
                    continue;
                }
                // `Some(v)` of an `Option` that keeps a borrow: `v` is that borrow.
                if let Type::Borrow(b) = ty.base {
                    let (inner, m) = crate::types::borrow_info(b);
                    // Through a value only lent for reading, a borrow for changing
                    // inside it can only be read (Rust's `&&mut T`).
                    let m = m && !read_only_value;
                    let id = c.declare(&name, Ty { base: inner, reference: if m { RefKind::Mut } else { RefKind::Shared } }, false);
                    c.kept_borrows.insert((name.1.start, name.1.end));
                    let kept = c.out_of_field(&ename, &field, c.carried(value));
                    c.hold(id, kept);
                    continue;
                }
                if let Some((elem, true)) = ty.base.amp() {
                    // `Some(r)` of an `Option<&mut i32>`: the borrow it holds, lent on.
                    let t = if read_only_value { crate::types::intern_ref(elem, false) } else { ty.base };
                    let id = c.declare(&name, Ty::value(t), false);
                    c.amp_uses.insert((name.1.start, name.1.end));
                    let mut kept = c.out_of_field(&ename, &field, c.carried(value));
                    if let Some(root) = c.ref_root(&strip_marker(value).0) {
                        let part = c.part_of(&strip_marker(value));
                        kept.push(Origin::Local { target: root, part, mutable: !read_only_value, span: value.1.clone(), reborrow: c.free_at_end(root), lt: None });
                    }
                    c.hold(id, kept);
                    continue;
                }
                if borrowed && !ty.is_copy() && !ty.is_unknown() {
                    // `match (mut e)`: data that is not copied is lent for changing
                    // (Rust's `&mut`); numbers and `bool` stay copies.
                    let reference = if mut_match { RefKind::Mut } else { RefKind::Shared };
                    let id = c.declare(&name, Ty { base: ty.base, reference }, false);
                    if !mut_match {
                        c.match_reads.insert(id);
                    }
                    c.borrows.insert((name.1.start, name.1.end), ());
                    let mut kept = origins.clone();
                    if carries_borrow(ty.base) {
                        kept.extend(c.out_of_field(&ename, &field, c.carried(value)));
                    }
                    c.hold(id, kept);
                } else {
                    let id = c.declare(&name, Ty::value(ty.base), false);
                    if mut_match {
                        c.match_copies.insert(id);
                    }
                    if carries_borrow(ty.base) {
                        // (a copy: what the value holds, not a borrow of the value)
                        let kept = c.out_of_field(&ename, &field, c.held_inside(value));
                        c.hold(id, kept);
                    }
                }
            }
        })
    }

    /// `Color::Red`, `Shape::Circle(2.5)`, `Shape::Rect { w = 2.0, h = 3.0 }` – a new enum value.
    /// `Shape::unit`, `Tree::leaf` – a function of an enum (not one of its variants).
    fn is_enum_fn(&self, ty: &Spanned<String>, variant: &Spanned<String>) -> bool {
        let Some(&eid) = self.enum_ids.get(&ty.0) else { return false };
        let has = |n: &String| self.methods.contains_key(&(crate::types::ENUM_KEY + eid, n.clone()));
        !self.enums[&eid].variants.iter().any(|v| v.name == variant.0)
            && (has(&variant.0) || self.same_names.get(&variant.0).is_some_and(|l| l.iter().any(|(n, _)| has(n))))
    }

    /// `Shape::unit` without `( )` – the function of an enum as a value.
    fn enum_fn_value(&mut self, ty: &Spanned<String>, targs: &[Spanned<TypeExpr>], name: &Spanned<String>) -> (Ty, Vec<Origin>) {
        let eid = self.enum_ids[&ty.0];
        let sig = self.methods[&(crate::types::ENUM_KEY + eid, name.0.clone())].clone();
        if sig.receiver.is_some() {
            self.err(&name.1, format!("`{}` takes `this`; call it on a value", name.0))
                .help(format!("e.g. `value.{}(...)`", name.0));
            return unknown();
        }
        if self.generic_enums.contains_key(&ty.0) {
            self.err(&name.1, format!("`{}::{}` of the generic enum `{}` can only be called", ty.0, name.0, ty.0))
                .help(format!("call it: `{}::{}(...)`", ty.0, name.0));
            return unknown();
        }
        if let Some(a) = targs.first() {
            self.err(&a.1, format!("`{}` has no type parameters", ty.0));
        }
        (Self::fn_value_type(&sig.params, sig.ret), Vec::new())
    }

    #[allow(clippy::too_many_arguments)]
    fn variant_expr(
        &mut self,
        ty: &Spanned<String>,
        targs: &[Spanned<TypeExpr>],
        variant: &Spanned<String>,
        args: &VariantArgs,
        span: &Span,
        expected: Option<Ty>,
        ctx: Ctx,
    ) -> (Ty, Vec<Origin>) {
        let read_args = |c: &mut Self| match args {
            VariantArgs::None => {}
            VariantArgs::Tuple(a, _) => c.check_args_read(a),
            VariantArgs::Named(fs) => {
                for (_, v) in fs {
                    c.check_expr(v, None, Ctx::Read);
                }
                c.take_origins();
            }
        };
        let Some(&eid) = self.enum_ids.get(&ty.0) else {
            self.err(&ty.1, format!("cannot find enum `{}`", ty.0));
            read_args(self);
            return unknown();
        };
        let ename = ty.0.clone();
        let mut eid = eid;
        if self.generic_enums.contains_key(&ename) {
            if self.enums[&eid].variants.iter().any(|v| v.name == variant.0) {
                match self.variant_enum(ty, targs, variant, args, span, expected) {
                    Some(id) => {
                        eid = id;
                        if targs.is_empty() {
                            match crate::types::type_expr_in_generics(Type::Enum(id), span) {
                                Some(t) => self.variant_types.insert((span.start, span.end), t.0),
                                None => self.variant_types.remove(&(span.start, span.end)),
                            };
                        }
                    }
                    None => {
                        read_args(self);
                        return unknown();
                    }
                }
            }
        } else if let Some(a) = targs.first() {
            self.err(&a.1, format!("`{ename}` has no type parameters"))
                .help(format!("write `{ename}::{}`", variant.0));
        }
        let variants = self.enums[&eid].variants.clone();
        let Some(v) = variants.iter().find(|v| v.name == variant.0) else {
            let names: Vec<String> = variants.iter().map(|v| format!("`{}`", v.name)).collect();
            self.err(&variant.1, format!("enum `{ename}` has no variant `{}`", variant.0))
                .help(format!("its variants are {}", names.join(", ")));
            read_args(self);
            return plain(Type::Enum(eid));
        };
        let example = variant_value_example(&ename, v);
        let actx = if ctx == Ctx::Return { Ctx::Return } else { Ctx::Own };
        let mut kept: Vec<Origin> = Vec::new();
        match (&v.kind, args) {
            (VKind::Unit, VariantArgs::None) => {}
            (VKind::Unit, _) => {
                let at = match args {
                    VariantArgs::Tuple(_, s) => s.clone(),
                    _ => span.clone(),
                };
                self.err(&at, format!("`{ename}::{}` carries no data", v.name))
                    .help(format!("write just `{ename}::{}`", v.name));
                read_args(self);
            }
            (VKind::Tuple(ts), VariantArgs::Tuple(given, _)) => {
                if ts.len() != given.len() {
                    self.err(span, format!("`{ename}::{}` carries {} value(s), but {} were given", v.name, ts.len(), given.len()))
                        .help(format!("write e.g. `{example}`"));
                }
                for (a, t) in given.iter().zip(ts) {
                    if let Type::Borrow(b) = t.base {
                        let o = self.kept_borrow(a, b, None);
                        kept.extend(o);
                        continue;
                    }
                    self.check_expr_expect(a, *t, actx);
                    self.take_origins();
                }
                if given.len() > ts.len() {
                    self.check_args_read(&given[ts.len()..]);
                }
            }
            (VKind::Named(fs), VariantArgs::Named(given)) => {
                let mut seen = HashSet::default();
                for (fname, value) in given {
                    if !seen.insert(fname.0.clone()) {
                        self.err(&fname.1, format!("field `{}` is set twice", fname.0));
                    }
                    match fs.iter().find(|f| f.0 == fname.0) {
                        Some((_, Ty { base: Type::Borrow(b), .. })) => {
                            let o = self.kept_borrow(value, *b, Some(&fname.0));
                            kept.extend(o);
                            continue;
                        }
                        Some(f) => {
                            self.check_expr_expect(value, f.1, actx);
                        }
                        None => {
                            self.err(&fname.1, format!("variant `{}` has no field `{}`", v.name, fname.0));
                            self.check_expr(value, None, Ctx::Read);
                        }
                    }
                    self.take_origins();
                }
                let missing: Vec<String> = fs.iter().filter(|f| !seen.contains(&f.0)).map(|f| format!("`{}`", f.0)).collect();
                if !missing.is_empty() {
                    self.err(span, format!("missing field(s) {} in `{ename}::{}`", missing.join(", "), v.name))
                        .help("every field must be set; Flint has no default values");
                }
            }
            (VKind::Tuple(_), _) => {
                self.err(span, format!("`{ename}::{}` needs its data in `( )`", v.name))
                    .help(format!("write e.g. `{example}`"));
                read_args(self);
            }
            (VKind::Named(_), _) => {
                self.err(span, format!("`{ename}::{}` needs its fields in `{{ }}`", v.name))
                    .help(format!("write e.g. `{example}`"));
                read_args(self);
            }
        }
        (Ty::value(Type::Enum(eid)), kept)
    }

    /// `Status::from(n)` – the variant with number `n`, or an error: `Result<Status, string>`.
    fn enum_from(&mut self, ty: &Spanned<String>, args: &VariantArgs, span: &Span) -> (Ty, Vec<Origin>) {
        let given: &[Spanned<Expr>] = match args {
            VariantArgs::Tuple(a, _) => a,
            _ => &[],
        };
        let Some(&eid) = self.enum_ids.get(&ty.0) else {
            self.err(&ty.1, format!("cannot find enum `{}`", ty.0));
            self.check_args_read(given);
            return unknown();
        };
        let ename = ty.0.clone();
        if self.enums[&eid].has_data {
            self.err(span, format!("`{ename}::from` does not exist: the variants of `{ename}` carry data, so they have no numbers"))
                .help("create a value with one of its variants");
            self.check_args_read(given);
            return unknown();
        }
        if !matches!(args, VariantArgs::Tuple(..)) || given.len() != 1 {
            self.err(span, format!("`{ename}::from` takes 1 argument (a number), but {} were given", given.len()))
                .help(format!("e.g. `{ename}::from(n)`"));
            self.check_args_read(given);
        } else {
            let t = self.check_expr(&given[0], None, Ctx::Read);
            self.take_origins();
            if !t.is_unknown() && !t.base.is_int() {
                self.err(&given[0].1, format!("`{ename}::from` takes an integer, this is `{t}`"));
            }
        }
        plain(intern_result(Type::Enum(eid), Type::Str))
    }

    /// `(Status)n` – a number to an enum without data. A number that is the value
    /// of no variant gives the default variant (`enum Status { ... } = Unknown;`).
    fn cast_to_enum(&mut self, eid: usize, inner: &Spanned<Expr>, span: &Span) -> Type {
        let ename = self.enums[&eid].name.clone();
        let has_data = self.enums[&eid].has_data;
        let repr = self.enums[&eid].repr;
        let values = self.enums[&eid]
            .variants
            .iter()
            .map(|v| format!("{} = {}", v.name, v.value))
            .collect::<Vec<_>>()
            .join(", ");
        let literal = match &inner.0 {
            Expr::Int(_) => const_int(&inner.0),
            Expr::Unary(UnOp::Neg, i) if matches!(i.0, Expr::Int(_)) => const_int(&inner.0),
            _ => None,
        };
        if let (Some(v), false) = (literal, has_data) {
            // A number known while compiling must be the number of a variant.
            let found = self.enums[&eid].variants.iter().any(|x| x.value == v);
            if found {
                self.check_expr(inner, Some(Ty::value(repr)), Ctx::Read);
            } else {
                self.check_expr(inner, None, Ctx::Read);
                let help = format!("the variants of `{ename}` are {values}");
                self.err(span, format!("{v} is not the number of any variant of `{ename}`"))
                    .label(format!("not a `{ename}`"))
                    .help(help);
            }
            self.take_origins();
            return Type::Enum(eid);
        }
        let t = self.check_expr(inner, None, Ctx::Read);
        self.take_origins();
        if t.is_unknown() || t.base == Type::Enum(eid) {
            return Type::Enum(eid);
        }
        if has_data {
            self.err(span, format!("cannot cast `{t}` to `{ename}`: its variants carry data"))
                .help(format!("create a value with a variant, e.g. `{ename}::Variant(...)`"));
            return Type::Enum(eid);
        }
        if !t.base.is_int() {
            let e = self.err(span, format!("cannot cast `{t}` to `{ename}`"));
            e.label("only an integer can become an enum");
            if t.base.is_float() {
                e.help(format!("convert it to an integer first: `({ename})({repr})x`"));
            }
            return Type::Enum(eid);
        }
        if self.enums[&eid].default.is_none() {
            let first = self.enums[&eid].variants.first().map(|v| v.name.clone()).unwrap_or("A".into());
            self.err(span, format!("`({ename})n` needs a default variant for numbers that are no variant"))
                .label(format!("`{ename}` has no default"))
                .help(format!(
                    "choose one after the braces: `enum {ename} {{ ... }} = {first};` – or use `{ename}::from(n)`, which gives a `Result`"
                ));
        }
        Type::Enum(eid)
    }

    /// `return own x;` / `return mut x;`: what the signature already says is not
    /// written again at `return`. Reports it; the value is then checked as usual.
    fn return_marker(&mut self, v: &Spanned<Expr>, ret: Ty) {
        let (word, inner_start, text) = match &v.0 {
            Expr::Own(inner) if self.literal_kind(&inner.0).is_none() => ("own", inner.1.start, expr_text(&inner.0)),
            Expr::MutRef(place) => ("mut", place.root.1.start, Some(place_string(place))),
            Expr::MutOf(inner) => ("mut", inner.1.start, expr_text(&inner.0)),
            Expr::Slice { base, mutable: true, .. } => ("mut", base.1.start, None),
            _ => return,
        };
        if v.1.start >= inner_start {
            return;
        }
        // `return a * b;` with an operator that gives a new value: nobody wrote this `own`
        // (the call it became has the span of the operator, see `op_traits`).
        if let Expr::Own(inner) = &v.0 {
            if matches!(&inner.0, Expr::MethodCall { recv, .. } if inner.1.start >= recv.1.end && recv.1.start < recv.1.end)
                || matches!(&inner.0, Expr::MethodCall { recv, .. } if inner.1.end <= recv.1.start)
            {
                return;
            }
        }
        let what = if ret.reference == RefKind::Mut { format!("mut {} fn", ret.base) } else { format!("own {} fn", ret.base) };
        let help = match text {
            Some(t) => format!("write `return {t};`"),
            None => format!("remove `{word}`"),
        };
        self.err(&v.1, format!("`{word}` is not written at `return`: the function already says `{what}`"))
            .help(help);
    }

    /// What a returned value that may hold borrowed text (`string`,
    /// `Option<string>`, `(string, i32)`...) borrows: only what the caller lent
    /// through the parameter the result is tied to (Rust's lifetime elision),
    /// or nothing (text written in the program).
    fn returned_text(&mut self, origins: &[Origin], v: &Spanned<Expr>, ret: Ty) {
        self.check_ret_marks(origins, v);
        for o in origins {
            match o {
                Origin::Temp(at) => {
                    self.err(&v.1, if ret.base.amp().is_some() { "cannot return a borrow of a temporary value" } else { "cannot return text borrowed from a temporary value" })
                        .label("the temporary ends with this statement")
                        .note(at.clone(), "the temporary value is made here")
                        .help(match ret.base.amp() {
                            Some((e, _)) if e.is_copy() => format!("return the value itself (`{e} fn ...`)"),
                            Some((e, _)) => format!("return the new value itself (`own {e} fn ...`)"),
                            None => "return a new `String` instead (`own String fn ...`)".to_string(),
                        });
                    return;
                }
                // A borrow of what a parameter lends (`this.items[i]`): the parameter's own origin counts.
                Origin::Local { reborrow: true, .. } => {}
                Origin::Local { target, span, .. } => {
                    let name = self.vars[*target].name.clone();
                    if self.vars[*target].global.is_some() {
                        continue;
                    }
                    if self.returns_captured(*target, keeps_mut_borrow(ret.base), &v.1) {
                        continue;
                    }
                    let text = ret.base.to_string().contains("string") || ret.base == Type::Str;
                    let what = if text { "text borrowed from" } else { "a borrow of" };
                    let help = if text {
                        "return a new `String` instead (`own String fn ...`, `return own String::from(...)`), or borrow from a parameter".to_string()
                    } else {
                        format!("return a new value instead (`own {} fn ...`), or borrow from a parameter", ret.base)
                    };
                    // (`r := &count(); return r;`: the hidden variable of `keep_temp`)
                    let of = if name.starts_with("__t") { "a new value".to_string() } else { format!("the local variable `{name}`") };
                    let ends = if name.starts_with("__t") { "the value".to_string() } else { format!("`{name}`") };
                    self.err(&v.1, format!("cannot return {what} {of}"))
                        .label(format!("{ends} ends when the function returns"))
                        .note(span.clone(), "borrowed here")
                        .help(help);
                    return;
                }
                Origin::Param(bits, _) => {
                    if !self.captured.is_empty() && bits & (CLOSURE_BIT | CLOSURE_BIT << 32) != 0 {
                        self.returns_closure_part(keeps_mut_borrow(ret.base), "what it uses from outside", &v.1);
                    }
                    self.param_source_check(*bits, v, ret);
                }
            }
        }
    }

    /// What the results of functions and methods with lifetimes written on them
    /// borrow (for the calls).
    fn collect_lifetimes(&mut self, program: &Program) {
        if self.no_lifetimes() {
            return;
        }
        for f in &program.funcs {
            if let Some(tie) = self.tie_of(f, &[], &[]) {
                self.ties.insert(f.name.0.clone(), tie);
            }
        }
        for t in &program.traits {
            for m in &t.methods {
                let own: Vec<String> = t.lts.iter().map(|l| l.0.clone()).collect();
                if let Some(tie) = self.tie_of(&m.func, &own, &self.names_of_trait(t)) {
                    self.ties.insert(format!("{}::{}", t.name.0, m.func.name.0), tie);
                }
            }
        }
        for (method, default) in self.default_methods.clone() {
            if let Some(tie) = self.ties.get(&default).cloned() {
                let tie = self.tie_of_default(program, &method, &default, tie);
                self.ties.insert(method, tie);
            }
        }
        for imp in &program.impls {
            let own = self.impl_lts(imp);
            let names: Vec<String> = imp.generics.iter().map(|g| g.name.0.clone()).collect();
            for m in &imp.methods {
                // Without lifetimes in the `impl` those of the trait hold.
                let of_trait = || self.ties.get(&format!("{}::{}", imp.trait_name.as_ref()?.0, crate::ast::base_method_name(&m.func.name.0))).cloned().map(|t| self.tie_in_impl(imp, t));
                if let Some(tie) = self.tie_of(&m.func, &own, &names).or_else(of_trait) {
                    self.ties.insert(format!("{}::{}", imp.target.0, m.func.name.0), tie);
                }
            }
        }
    }

    /// The names in a type as it is written.
    fn names_in(t: &TypeExpr) -> Vec<String> {
        fn names(t: &TypeExpr, out: &mut Vec<String>) {
            match t {
                TypeExpr::Named { name, .. } => out.push(name.clone()),
                TypeExpr::Tuple { elems, .. } => elems.iter().for_each(|e| names(&e.0, out)),
                TypeExpr::Generic { args, .. } => args.iter().for_each(|e| names(&e.0, out)),
                TypeExpr::Array { elem, .. } | TypeExpr::Ptr { elem, .. } | TypeExpr::Lifetime { inner: elem, .. } => names(&elem.0, out),
                TypeExpr::Func { .. } | TypeExpr::Value { .. } => {}
            }
        }
        let mut out = Vec::new();
        names(t, &mut out);
        out
    }

    /// The parameters of `f` whose type shares a type parameter with the result (bits as in
    /// `Origin::Param`); `of_this`: the names that `this` brings (`Self`, `T` of `impl<T>`).
    fn shared(f: &Func, of_this: &[String]) -> u64 {
        let own: Vec<&String> = f.generics.iter().map(|g| &g.name.0).chain(of_this).collect();
        let of = |t: &TypeExpr| -> Vec<String> {
            let mut out = Self::names_in(t);
            // (`V` of `V::Value`)
            let parts = out.iter().filter_map(|n| n.split_once("::")).map(|(b, _)| b.to_string()).collect::<Vec<_>>();
            out.extend(parts);
            out.retain(|n| own.contains(&n));
            out
        };
        let ret = of(&f.ret.0);
        let this = ret.iter().any(|n| of_this.contains(n)) as u64;
        f.params.iter().enumerate().filter(|(_, p)| of(&p.ty.0).iter().any(|n| ret.contains(n))).fold(this, |m, (i, _)| m | 1u64 << (i + 1).min(31))
    }

    /// The names in the signatures of a trait that belong to the type that has it (the
    /// associated types also from the supertraits).
    fn names_of_trait(&self, t: &TraitDecl) -> Vec<String> {
        let inherited = self.with_supers(&t.name.0).into_iter().filter_map(|s| self.traits.get(&s)).flat_map(|s| s.assoc.clone());
        std::iter::once("Self".to_string()).chain(inherited).chain(t.generics.iter().map(|g| g.name.0.clone())).collect()
    }

    /// The traits whose values may hold borrows: their methods tie a result of a type of
    /// the trait to a parameter with a lifetime, or work with a type of such a trait
    /// (`own Option<T> fn next<T>(mut this) where T : Read`).
    fn collect_lending(&mut self, program: &Program) {
        let mut parts = Vec::new();
        for t in &program.traits {
            for m in t.methods.iter().filter(|m| self.tie_of(&m.func, &[], &[]).is_some_and(|t| t.mask & 1 != 0)) {
                let names = Self::names_in(&m.func.ret.0);
                parts.extend(t.assoc.iter().filter(|a| names.iter().any(|n| *n == a.0 || n.strip_prefix("Self::") == Some(a.0.as_str()))).map(|a| (t.name.0.clone(), a.0.clone())));
            }
        }
        crate::types::set_lent_parts(parts);
        let mut found: Vec<String> = Vec::new();
        if !self.no_lifetimes() {
            let ties = |t: &TraitDecl| {
                t.methods.iter().any(|m| {
                    let sig = self.traits.get(&t.name.0).and_then(|i| i.methods.iter().find(|(n, _)| *n == m.func.name.0));
                    self.tie_of(&m.func, &[], &[]).is_some_and(|t| t.mask & !1 != 0) && sig.is_some_and(|(_, s)| is_generic(s.ret.base))
                })
            };
            found = program.traits.iter().filter(|t| ties(t)).map(|t| t.name.0.clone()).collect();
        }
        while !found.is_empty() {
            let more: Vec<String> = self
                .traits
                .iter()
                .filter(|(n, t)| {
                    let uses = |gp: &GP| matches!(gp, GP::Type(p) if crate::types::param_bounds(*p).iter().any(|b| found.contains(b)));
                    !found.contains(n) && (t.supers.iter().any(|s| found.contains(s)) || t.method_generics.values().flatten().any(|(_, gp)| uses(gp)))
                })
                .map(|(n, _)| n.clone())
                .collect();
            if more.is_empty() {
                break;
            }
            found.extend(more);
        }
        crate::types::set_lending_traits(found);
    }

    fn collect_trait_rets(&mut self, program: &Program) {
        for t in &program.traits {
            for m in &t.methods {
                if let Some(r) = self.trait_ret(program, &t.name.0, &m.func.name.0) {
                    self.trait_rets.insert(format!("{}::{}", t.name.0, m.func.name.0), r);
                }
            }
        }
        for imp in &program.impls {
            let Some(tr) = &imp.trait_name else { continue };
            for m in &imp.methods {
                if let Some(r) = self.trait_rets.get(&format!("{}::{}", tr.0, crate::ast::base_method_name(&m.func.name.0))).cloned() {
                    let r = TraitRet { tie: r.tie.map(|t| self.tie_in_impl(imp, t)), ..r };
                    self.trait_rets.insert(format!("{}::{}", imp.target.0, m.func.name.0), r);
                }
            }
        }
        for (method, default) in &self.default_methods {
            if let Some(r) = self.trait_rets.get(default).cloned() {
                let r = TraitRet { tie: r.tie.map(|t| self.tie_of_default(program, method, default, t)), ..r };
                self.trait_rets.insert(method.clone(), r);
            }
        }
    }

    /// What the signature of a method in a trait says about its result; `None` when the
    /// type there shows a borrow (then the usual rules hold).
    fn trait_ret(&self, program: &Program, tr: &str, method: &str) -> Option<TraitRet> {
        let info = self.traits.get(tr)?;
        let (_, sig) = info.methods.iter().find(|(n, _)| n == method)?;
        let name = format!("{}::{method}", tr.rsplit("::").next().unwrap_or(tr));
        let tie = self.ties.get(&format!("{tr}::{method}")).cloned();
        if tie.is_none() && (sig.ret.is_ref() || shows_borrow(sig.ret.base)) {
            return None;
        }
        let own: Vec<usize> = info.method_generics.get(method).into_iter().flatten().filter_map(|(_, gp)| if let GP::Type(p) = gp { Some(*p) } else { None }).collect();
        let of_trait = |t: Type| {
            holds_in(t, &mut Vec::new(), &|t| match t {
                Type::Param(p) => !own.contains(&self.projections.get(&p).map_or(p, |k| k.0)),
                _ => false,
            })
        };
        let holds = sig.params.iter().enumerate().filter(|(_, p)| of_trait(p.base)).fold(1, |m, (i, _)| m | 1u64 << (i + 1).min(31));
        let decl = program.traits.iter().find(|t| t.name.0 == tr);
        let shared = decl.and_then(|t| Some(Self::shared(&t.methods.iter().find(|m| m.func.name.0 == method)?.func, &self.names_of_trait(t))));
        let holds = holds | shared.unwrap_or(0);
        Some(TraitRet { name, tie, holds })
    }

    /// Checks the lifetimes written in the signature of `f` (each name is used
    /// at least twice, unless it is one of the struct's) and gives what its
    /// result borrows.
    fn signature_tie(&mut self, f: &Func) -> Option<lifetimes::Tie> {
        if self.no_lifetimes() {
            return None;
        }
        let own = self.self_lts.clone();
        let mut uses: Vec<Spanned<String>> = f.params.iter().flat_map(|p| self.lts_of(&p.ty)).collect();
        uses.extend(self.lts_of(&f.ret));
        uses.extend(f.wheres.iter().flat_map(|w| w.lts.iter().flatten().cloned()));
        let mut beside: Vec<String> = f.params.iter().map(|p| &p.ty).chain([&f.ret]).flat_map(|t| self.lts_beside(t)).collect();
        beside.extend(f.wheres.iter().flat_map(|w| w.lts.iter().filter(|l| l.len() > 1).flatten().map(|l| l.0.clone())));
        for n in &uses {
            // (`Pair<'a, 'b> p` names both, also where only one of them matters.)
            let count = if beside.contains(&n.0) { 2 } else { uses.iter().chain(&f.this_lt).filter(|m| m.0 == n.0).count() };
            // `'static`: text that lives for the whole program (a literal, a `const`).
            if count == 1 && !own.contains(&n.0) && !self.scope_lts.contains(&n.0) && n.0 != "static" && self.lt_reported.insert((n.1.start, n.1.end)) {
                self.err(&n.1, format!("the lifetime `'{}` is used only once in this signature", n.0))
                    .help("a lifetime ties the result to a parameter: write the same name on both (`string<'a> fn pick(string<'a> text, string sep)`), or leave it out");
            }
        }
        if let Some(n) = f.this_lt.as_ref().filter(|n| !uses.iter().any(|m| m.0 == n.0)) {
            if self.lt_reported.insert((n.1.start, n.1.end)) {
                self.err(&n.1, format!("the lifetime `'{}` is used only once in this signature", n.0))
                    .help("a lifetime ties the result to `this`: write the same name on the result, or leave it out");
            }
        }
        self.tie_of(f, &own, &self.this_names)
    }

    /// The result of a function may borrow only from the parameter it is tied
    /// to (like Rust's lifetime elision): `this` when the method borrows it,
    /// else the only parameter that lends something.
    fn param_source_check(&mut self, bits: u64, v: &Spanned<Expr>, ret: Ty) {
        let extra = bits & !self.ret_source;
        if extra == 0 {
            return;
        }
        // The contents of a parameter are named like the parameter.
        let extra = self.params_of(extra);
        let names = |mask: u64, lenders: &[(u64, String)]| -> Vec<String> {
            lenders.iter().filter(|(b, _)| mask & b != 0).map(|(_, n)| format!("`{n}`")).collect()
        };
        let from = names(extra, &self.lenders).join(", ");
        let all = names(u64::MAX, &self.lenders).join(", ");
        let only = names(self.ret_source, &self.lenders).join(", ");
        let source = self.ret_source;
        // A new value of text is a `String`; `string` itself is only a view.
        let new_ty = if ret.base == Type::Str { "String".to_string() } else { ret.base.to_string() };
        let named = self.ret_named.clone();
        let of_trait = self.ret_trait.as_ref().map(|r| r.name.clone());
        let e = self.err(&v.1, format!("the result of this function cannot borrow from {from}"));
        if let Some(name) = of_trait {
            e.label(format!("the signature of `{name}` in the trait does not say that the result borrows it"))
                .help(format!("return a new value, or tie them with a lifetime in the trait: `string<'a> fn {}(&'a this, string<'a> text)`", name.rsplit("::").next().unwrap_or(&name)));
            return;
        }
        if let Some(names) = named {
            // (text of a parameter: how it is written there)
            let form = names.first().filter(|_| ret.base == Type::Str && from != "`this`").map(|n| format!(" (`string<'{n}> {}`)", from.trim_matches('`'))).unwrap_or_default();
            let names: Vec<String> = names.iter().map(|n| format!("`'{n}`")).collect();
            e.label(format!("the result is tied to what has {} in the signature", names.join(", ")))
                .help(format!("write the same lifetime on {from}{form}, or return a new value (`own {new_ty} fn ...`)"));
        } else if source & !CONTENTS_MASK == 1 {
            e.label("a method that borrows `this` gives a result tied to `this`")
                .help(format!("return something borrowed from `this`, or a new value (`own {new_ty} fn ...`)"));
        } else if source == 0 {
            e.label(format!("several parameters lend something ({all}), so it is not clear which one the result borrows"))
                .help(format!("return a new value (`own {new_ty} fn ...`), or take only one borrowed parameter"));
        } else {
            e.label(format!("the result is tied to {only}"));
        }
    }

    /// `return x;` in a function that returns a borrow (`T fn` / `mut T fn`).
    fn return_borrow(&mut self, v: &Spanned<Expr>, ret: Ty) {
        self.marker_optional = Some((v.1.start, v.1.end));
        self.ret_mut = ret.reference == RefKind::Mut;
        let found = self.check_expr_expect(v, ret, Ctx::Bind);
        let origins = self.take_origins();
        if found.is_unknown() {
            return;
        }
        match (ret.reference, found.reference) {
            // Text that is not borrowed is a literal or a `const`: it lives
            // in the program for its whole run (like Rust's `&'static str`).
            (RefKind::Shared, RefKind::None) if ret.base == Type::Str && found.base == Type::Str => return,
            (_, RefKind::None) => {
                self.err(&v.1, "this function returns a borrow, but this is a new value")
                    .label("not borrowed from a parameter")
                    .help(if ret.is_copy() {
                        "a `mut` number fn returns the place of a number to write into: `return this.values[i];`; to return a copy remove `mut` from the return type".to_string()
                    } else {
                        format!("write `own {} fn ...` to return a new value, or return a parameter (or a part of it)", ret.base)
                    });
                return;
            }
            (RefKind::Mut, RefKind::Shared) => {
                self.err(&v.1, format!("this function returns `mut {}`, so the borrow must allow changes", ret.base))
                    .help("return something the caller lent for changing: a `mut` parameter or a part of `mut this`");
                return;
            }
            _ => {}
        }
        for o in origins {
            if let Origin::Temp(at) = &o {
                self.err(&v.1, "cannot return a borrow of a temporary value")
                    .label("the temporary ends with this statement")
                    .note(at.clone(), "the temporary value is made here")
                    .help(format!("return a new value instead: `own {} fn ...`", ret.base));
                continue;
            }
            if let Origin::Param(bits, _) = &o {
                if !self.captured.is_empty() && bits & (CLOSURE_BIT | CLOSURE_BIT << 32) != 0 {
                    self.returns_closure_part(ret.reference == RefKind::Mut, "what it uses from outside", &v.1);
                }
                self.param_source_check(*bits, v, ret);
                continue;
            }
            if let Origin::Local {
                target,
                span: at,
                reborrow: false,
                ..
            } = o
            {
                let name = self.vars[target].name.clone();
                if self.vars[target].global == Some(GlobalKind::Static) {
                    // An unchanging `static` lives for the whole program (Rust `&'static`).
                    continue;
                }
                if self.returns_captured(target, ret.reference == RefKind::Mut, &v.1) {
                    continue;
                }
                if self.vars[target].global.is_some() {
                    self.err(&v.1, format!("cannot return a borrow of the global `{name}` (yet)"))
                        .note(at, "borrowed here")
                        .help(format!("only something the caller lent (a parameter) can be returned as a borrow; return a copy with `own {} fn ...` and `return {name}.copy();`", ret.base));
                    continue;
                }
                let help = match ret.base {
                    Type::Slice(_) => format!(
                        "only something the caller lent (a parameter) can be returned as a borrow; to return values of `{name}`, return an array with a length: `{}[N] fn ...`",
                        ret.base.elem().unwrap()
                    ),
                    _ => format!(
                        "only something the caller lent (a parameter) can be returned as a borrow; to return `{name}` itself, write `own {} fn ...`",
                        ret.base
                    ),
                };
                self.err(&v.1, format!("cannot return a borrow of local variable `{name}`"))
                    .label(format!("`{name}` ends when the function returns"))
                    .note(at, "borrowed here")
                    .help(help);
            }
        }
    }

    /// `x = value;` – changes what `x` itself holds. On a variable this works like
    /// the declaration: `x = b` borrows `b`, `x = mut b` borrows it for changing,
    /// `x = own b` / `x = b.copy()` / a new value makes `x` the owner. The value
    /// `x` pointed to before is never overwritten. Only a `mut` parameter writes
    /// to the caller's variable.
    /// `*out = &local;` for a parameter `&mut *mut T out` (or a `mut T out` with a pointer
    /// `T`): the caller would get the address of a variable that is gone when the
    /// function returns.
    fn local_address(&mut self, out: &str, value: &Spanned<Expr>) {
        let Expr::AddrOf { inner, .. } = &value.0 else { return };
        let Some(local) = expr_root(&inner.0).and_then(|r| self.lookup(r)) else { return };
        let v = &self.vars[local];
        if v.param.is_none() && v.global.is_none() && !v.from_param {
            let (vn, vdecl) = (v.name.clone(), v.decl.clone());
            self.err(&value.1, format!("`{out}` gives the caller the address of `{vn}`, which no longer exists when the function returns"))
                .note(vdecl, "a local variable of this function")
                .help(format!("point `{out}` to something the caller gave (a parameter) or to a `static`"));
        }
    }

    fn assign_var(&mut self, name: &Spanned<String>, value: &Spanned<Expr>) {
        let Some(id) = self.lookup(&name.0) else {
            self.missing_var(&name.0, &name.1);
            self.check_expr(value, None, Ctx::Read);
            return;
        };
        let ty = self.vars[id].ty;
        let base = Ty::value(ty.base);
        let decl = self.vars[id].decl.clone();
        let n = name.0.clone();
        if let Some(kind) = self.vars[id].global {
            match kind {
                GlobalKind::Mut => {
                    self.const_global_use(id, &name.1);
                    // A global always owns its value.
                    if ty.is_unknown() {
                        self.check_expr(value, None, Ctx::Read);
                    } else {
                        self.check_expr_expect(value, base, Ctx::Own);
                    }
                    self.take_origins();
                    self.access(id, Access::Write, &name.1);
                }
                GlobalKind::Const | GlobalKind::Static => {
                    self.check_expr(value, None, Ctx::Read);
                    self.take_origins();
                    let local = !self.global_ids.contains_key(&n);
                    let (what, help) = match (kind, local) {
                        (GlobalKind::Const, true) => ("a `const`", format!("a `const` never changes; declare `mut {base} {n} = ...;` for a value that changes")),
                        (GlobalKind::Const, false) => ("a `const`", format!("declare it as `static mut {base} {n} = ...;` to change it")),
                        _ => ("a `static` that is not `mut`", format!("declare it as `static mut {base} {n} = ...;` to change it")),
                    };
                    self.err(&name.1, format!("cannot assign to `{n}`: it is {what}"))
                        .note(decl, "declared here")
                        .help(help);
                }
            }
            return;
        }
        match self.vars[id].param {
            Some(Mode::Read) if matches!(base.base, Type::Ptr(_) | Type::Ref(_)) && !self.vars[id].mutable => {
                self.check_expr(value, None, Ctx::Read);
                self.pointer_param_err(id, &name.1, &format!("assign to `{n}`"));
            }
            Some(Mode::Read) if !self.vars[id].mutable => {
                self.check_expr(value, None, Ctx::Read);
                let help = if base.is_copy() {
                    format!("copy it into a variable (`mut my_{n} := {n};`), or declare `mut {base} {n}` to change the caller's variable")
                } else {
                    format!("declare it as `mut {base} {n}` to change the caller's value, or `own {base} {n}` to take your own")
                };
                self.err(&name.1, format!("cannot assign to `{n}`: it is a read-only parameter"))
                    .note(decl, "declared here")
                    .help(help);
            }
            // A borrow from outside of a lambda points where it does there.
            _ if self.captured.contains_key(&id) && ty.is_ref() && self.vars[id].param != Some(Mode::Mut) => {
                self.check_expr(value, None, Ctx::Read);
                self.err(&name.1, format!("a lambda cannot point `{n}`, a borrow from outside, to something else"))
                    .note(decl, "declared here")
                    .help("change the value it borrows, or point it elsewhere outside of the lambda");
            }
            // A `mut` parameter is the caller's value: `=` replaces it there. So does a
            // variable from outside of a lambda, whose place is there.
            _ if self.vars[id].param == Some(Mode::Mut) || (self.captured.contains_key(&id) && self.vars[id].mutable) => {
                if let Type::Ptr(_) = base.base {
                    self.local_address(&n, value);
                }
                self.check_expr_expect(value, base, Ctx::Own);
                // Writing through a borrow that a `move` closure took.
                if self.vars[id].param == Some(Mode::Mut) && !self.check_not_moved(id, &name.1) {
                    return;
                }
                if carries_borrow(base.base) {
                    let mut origins = self.take_origins();
                    origins.extend(self.carried(value));
                    self.store_borrowed(id, origins, &name.0, value);
                }
                self.access(id, Access::Write, &name.1);
                self.write_through.insert((name.1.start, name.1.end));
            }
            // A local variable or an `own` parameter.
            _ => {
                // `i32 x;` without `mut`: gets its value exactly once.
                let first_set = !self.vars[id].mutable && self.vars[id].deferred && matches!(self.states[id], VarState::Unset(_));
                if !self.vars[id].mutable && self.vars[id].deferred && !first_set {
                    self.check_expr(value, None, Ctx::Read);
                    self.take_origins();
                    let msg = if matches!(self.states[id], VarState::MaybeUnset(_)) {
                        format!("`{n}` may already have a value here")
                    } else {
                        format!("`{n}` already has a value")
                    };
                    let label = if matches!(self.states[id], VarState::MaybeUnset(_)) {
                        "it may have been set before (in a branch, or in an earlier round of a loop)"
                    } else {
                        "set a second time here"
                    };
                    self.err(&name.1, msg)
                        .label(label)
                        .note(decl, "declared here without `mut`")
                        .help(format!("a variable without `mut` gets its value only once; declare it `mut {} {n};` to change it later", base.base));
                    return;
                }
                if !self.vars[id].mutable && !first_set {
                    self.check_expr(value, None, Ctx::Read);
                    self.take_origins();
                    let what = if ty.is_ref() {
                        format!("cannot point `{n}` to something else because it is not `mut`")
                    } else {
                        format!("cannot assign to `{n}` because it is not `mut`")
                    };
                    let help = if self.match_copies.contains(&id) {
                        format!("`{n}` is a copy: a number or `bool` inside an enum is never lent; to change it, put a new variant in its place (`x = E::Variant(...)`)")
                    } else if self.match_reads.contains(&id) {
                        format!("`match` lends the data only for reading; write `match (mut ...)` to change what `{n}` holds")
                    } else if self.vars[id].for_init {
                        format!("a loop variable that changes must be `mut`: write `for (mut {n} := ...; ...; ...)`")
                    } else if self.vars[id].loop_var {
                        format!("to change the elements of the array, write `foreach (mut {n} in ...)`")
                    } else if matches!(base.base, Type::Ptr(_) | Type::Ref(_)) {
                        format!("declare it as `mut {} {n} = ...;` or `mut {n} := ...;`", base.base)
                    } else {
                        format!("declare it as `mut {n} := ...;`")
                    };
                    self.err(&name.1, what).note(decl, "declared here").help(help);
                    return;
                }
                let ctx = if base.is_copy() { Ctx::Own } else { Ctx::Bind };
                self.lit_target = self.vars[id].lit.then(|| (decl.start, decl.end));
                let found = self.check_expr_expect(value, base, ctx);
                self.lit_target = None;
                let mut origins = self.take_origins();
                if carries_borrow(base.base) {
                    origins.extend(self.carried(value));
                }
                self.access(id, Access::Write, &name.1);
                self.states[id] = VarState::Ok;
                self.loans.retain(|l| l.holder != Some(id));
                self.vars[id].from_param = false;
                self.vars[id].param_bits = 0;
                self.vars[id].param_marks.clear();
                if !found.is_unknown() {
                    self.vars[id].ty.reference = found.reference;
                }
                self.hold(id, origins);
            }
        }
    }

    /// `p.x = value;`
    fn assign_field(&mut self, target: &Place, value: &Spanned<Expr>) {
        if let Some(r) = self.rebind_field(target, value) {
            return r;
        }
        self.assign_target = true;
        let info = self.resolve_place_mut(target);
        self.assign_target = false;
        let Some(info) = info else {
            self.check_expr(value, None, Ctx::Read);
            return;
        };
        self.check_expr_expect(value, info.ty, Ctx::Own);
        if carries_borrow(info.ty.base) {
            let mut origins = self.take_origins();
            origins.extend(self.carried(value));
            let origins = self.into_place(&target.to_expr(), self.marks_for(info.ty.base, origins));
            self.store_borrowed(info.root, origins, &place_string(target), value);
        }
        let action = format!("change `{}`", place_string(target));
        if self.check_changeable(info.root, &target.root.1, &action) {
            self.access_part(info.root, &info.part, Access::Write, &target.root.1);
        }
        self.part_back(info.root, target);
    }

    /// `p.name = ...` puts back a field that was given away.
    fn part_back(&mut self, root: usize, target: &Place) {
        if let VarState::Partial(parts) = self.states[root].clone() {
            let mut path = Vec::new();
            for seg in &target.path {
                match seg {
                    Seg::Field(f) => path.push(f.0.clone()),
                    _ => return,
                }
            }
            let left: Vec<PartMove> = parts.into_iter().filter(|m| !path_prefix(&path, &m.path)).collect();
            self.states[root] = if left.is_empty() { VarState::Ok } else { VarState::Partial(left) };
        }
    }

    /// `e.p = mut other;` where `p` keeps a borrow (`&'a mut Player p;`): the
    /// field now borrows `other` (like `e.p = &mut other` in Rust); the value
    /// it borrowed before is not touched. `None` when `target` is not such a field.
    fn rebind_field(&mut self, target: &Place, value: &Spanned<Expr>) -> Option<()> {
        let Some(Seg::Field(last)) = target.path.last() else { return None };
        let parent = Place { root: target.root.clone(), path: target.path[..target.path.len() - 1].to_vec() };
        let pinfo = self.expr_place(&parent.to_expr().0)?;
        let Type::Struct(sid) = pinfo.ty.base else { return None };
        let Type::Borrow(b) = self.field_ty(sid, &last.0)?.base else { return None };
        self.assign_target = true;
        let info = if parent.path.is_empty() { self.resolve_place_mut(&Place { root: parent.root.clone(), path: Vec::new() }) } else { self.resolve_place_mut(&parent) };
        self.assign_target = false;
        let info = info?;
        let origins = self.kept_borrow(value, b, Some(&last.0));
        let action = format!("change `{}`", place_string(target));
        if self.check_changeable(info.root, &target.root.1, &action) {
            self.access_part(info.root, &info.part, Access::Write, &target.root.1);
        }
        let origins = self.into_place(&target.to_expr(), self.unmarked(origins));
        self.store_borrowed(info.root, origins, &place_string(target), value);
        self.part_back(info.root, target);
        Some(())
    }

    /// The variables that `e`, lent for changing, is a part of: the one it starts
    /// from (`v`, `v.a[0]`, `*b` on a wrapper), or for the result of a call
    /// (`v.getMut(0).unwrap()`) those it borrows for changing.
    fn changed_roots(&self, e: &Spanned<Expr>, origins: &[Origin]) -> Vec<usize> {
        let mut at = e;
        loop {
            match &at.0 {
                Expr::Var(n) => return self.lookup(n).into_iter().collect(),
                Expr::MutRef(p) => return self.lookup(&p.root.0).into_iter().collect(),
                Expr::Field { base, .. } | Expr::Index { base, .. } | Expr::Slice { base, .. } => at = base,
                Expr::MutOf(x) | Expr::Own(x) => at = x,
                Expr::Deref(x) if self.derefs.contains_key(&(at.1.start, at.1.end)) => at = x,
                Expr::AddrOf { inner, .. } => at = inner,
                // What lies behind a raw pointer is not followed.
                Expr::Deref(_) => return Vec::new(),
                _ => break,
            }
        }
        let mut out: Vec<usize> = Vec::new();
        for o in origins {
            match o {
                Origin::Local { target, mutable: true, .. } => out.push(*target),
                Origin::Param(b, _) => {
                    let bits = self.params_of(*b);
                    out.extend((0..self.vars.len()).filter(|&i| self.vars[i].param.is_some() && self.vars[i].param_bits & bits != 0));
                }
                _ => {}
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// `store_borrowed` for a value that is a part of one of `roots` (one error is enough).
    fn store_in(&mut self, roots: &[usize], origins: Vec<Origin>, value: &Spanned<Expr>) {
        let errors = self.errors.len();
        for &id in roots {
            if self.errors.len() == errors && carries_borrow(self.vars[id].ty.base) {
                let name = self.vars[id].name.clone();
                self.store_borrowed(id, origins.clone(), &name, value);
            }
        }
    }

    /// `p.name = s;`: the variable `p` now also borrows what `s` borrows. A
    /// value the function only borrowed (a parameter, `this`, a borrow) cannot
    /// keep something borrowed here: it would outlive it.
    fn store_borrowed(&mut self, root: usize, origins: Vec<Origin>, place: &str, value: &Spanned<Expr>) {
        if self.captured.contains_key(&root) {
            if !origins.is_empty() {
                let name = self.vars[root].name.clone();
                self.err(&value.1, format!("a lambda cannot store something borrowed in `{place}`: `{name}` comes from outside, and the borrow may end before it"))
                    .label("borrowed")
                    .help("store text that lives for the whole program (a literal or `const`), or a new value such as a `String`");
            }
            return;
        }
        let own_bits = self.vars[root].param_bits;
        // What the value already holds may be stored back into it.
        let own_bits = own_bits | self.contents_bits(own_bits);
        let (own, origins): (Vec<Origin>, Vec<Origin>) = origins.into_iter().partition(|o| matches!(o, Origin::Param(b, _) if *b & !own_bits == 0));
        if own.iter().any(|o| !self.stays_in_place(o)) && self.vars[root].param.is_some_and(|m| m != Mode::Own) {
            self.err(&value.1, format!("cannot store this in `{place}`: it borrows for another lifetime of `{}`", self.vars[root].name))
                .label("what this borrows may end sooner")
                .help("the caller keeps the lifetimes of the value apart, so a part may only get what borrows for its own lifetime");
            return;
        }
        // (an `own` parameter belongs to the function: its parts may borrow anything)
        let origins: Vec<Origin> = if self.vars[root].param == Some(Mode::Own) { own.into_iter().filter(|o| !self.stays_in_place(o)).chain(origins).collect() } else { origins };
        if origins.is_empty() {
            return;
        }
        let v = &self.vars[root];
        if v.param.is_none() && !v.ty.is_ref() && v.global.is_none() {
            self.hold(root, origins);
            return;
        }
        let name = v.name.clone();
        let whose = if v.param.is_some() { "the caller" } else { "another variable" };
        self.err(&value.1, format!("cannot store borrowed text in `{place}`: `{name}` belongs to {whose}, and the text may end before it"))
            .label("borrowed text")
            .help("store text that lives for the whole program (a literal or `const`), or a new `String`");
    }

    // ----- expressions --------------------------------------------------

    /// Checks an expression against an expected type and returns the found type.
    /// Only the base types are compared; whether a value is borrowed is checked
    /// by the caller.
    /// How many `deref` steps lead from `from` to `to` (each step through
    /// `DerefMut` when the value is lent for changing).
    fn deref_coercion(&mut self, from: Type, to: Type, mutable: bool) -> Option<usize> {
        let mut t = from;
        for n in 1..=8 {
            if let Some((elem, writable)) = t.amp() {
                // `show(r)` lends the value behind a borrow. A copy (`i32 x = r;`) needs `*r`.
                let copied = elem.is_copy() && !matches!(elem, Type::Str) && !mutable;
                if mutable && !writable {
                    return None;
                }
                if matches!(to, Type::Slice(_)) && !matches!(elem, Type::Slice(_)) && self.view_elem(elem) == to.elem() {
                    return Some(n);
                }
                if elem.fits_into(to) {
                    return (!copied).then_some(n);
                }
                t = elem;
                continue;
            }
            if mutable && !crate::types::has_impl(t, "std::core::DerefMut") {
                return None;
            }
            let next = self.deref_target(t)?;
            if next.fits_into(to) {
                return Some(n);
            }
            t = next;
        }
        None
    }

    /// `e` is a variable declared from a bare integer literal and a use needs
    /// the integer type `want`: noted, so the next check gives it that type.
    pub(super) fn note_lit(&mut self, e: &Spanned<Expr>, want: Type) {
        if !want.is_int() && !matches!(want, Type::Struct(_)) {
            return;
        }
        if let Expr::Var(n) = &e.0 {
            if let Some(id) = self.lookup(n) {
                let v = &self.vars[id];
                // a number, or a range of numbers (`r := 2..<4;` used as `Range<usize>`)
                if v.lit && v.ty.base != want && v.ty.base.is_int() && want.is_int() {
                    self.lit_found.push(((v.decl.start, v.decl.end), want));
                }
                // a range of numbers (`r := 2..<4;` used as `Range<usize>`): noted is the type of its numbers
                if v.lit && v.ty.base != want && generics::same_template(v.ty.base, want) {
                    if let Some((_, args)) = match want { Type::Struct(s) => crate::types::instance_of(s), _ => None } {
                        if let Some(crate::types::GArg::Type(t)) = args.first() {
                            self.lit_found.push(((v.decl.start, v.decl.end), t.clone()));
                        }
                    }
                }
            }
        }
    }

    /// `this` of a method with `&this` where its borrow `want` is expected.
    fn is_this_ref(&self, e: &Spanned<Expr>, want: Type) -> bool {
        self.this_amp && matches!(&e.0, Expr::Var(n) if n == "this" && self.lookup(n).is_some_and(|id| want.amp().is_some_and(|(t, _)| t == self.vars[id].ty.base)))
    }

    fn check_expr_expect(&mut self, e: &Spanned<Expr>, expected: Ty, ctx: Ctx) -> Ty {
        if let Expr::Match { .. } = &e.0 {
            // Every arm is checked against the expected type.
            self.match_strict = Some((e.1.start, e.1.end));
            return self.check_expr(e, Some(expected), ctx);
        }
        // `string t = p.name;`, `return p.name;` with a `String` field: a
        // `string` is a borrow, so the field is lent (deref coercion), not moved.
        let mut ctx = ctx;
        if let (Some((_, mutable)), true) = (expected.base.amp(), self.is_this_ref(e, expected.base)) {
            self.op_uses.insert((e.1.start, e.1.end), OpUse::ThisRef(mutable));
            return self.check_expr_expect(&op_traits::this_ref(e.clone(), mutable), expected, ctx);
        }
        // A slice `T[]` is a borrow already, so it fits `&'a T[]` without another `&`.
        if let (Some((want @ Type::Slice(_), false)), false) = (expected.base.amp(), matches!(e.0, Expr::AddrOf { .. } | Expr::Own(_) | Expr::MutRef(_) | Expr::MutOf(_) | Expr::Array(_))) {
            let quiet = std::mem::replace(&mut self.peek_quiet, true);
            let found = self.peek_type_in(e, Ctx::Bind).base;
            self.peek_quiet = quiet;
            if found == want {
                self.str_arg = false;
                self.ret_mut = false;
                self.check_expr_expect(e, Ty { base: want, reference: RefKind::Shared }, Ctx::Bind);
                self.op_uses.insert((e.1.start, e.1.end), OpUse::SameSlice);
                return expected;
            }
        }
        if matches!(ctx, Ctx::Own | Ctx::Return) && matches!(expected.base, Type::Str | Type::Slice(_)) && matches!(e.0, Expr::Var(_) | Expr::Field { .. } | Expr::Index { .. } | Expr::Deref(_) | Expr::AddrOf { raw: false, .. }) {
            let pt = self.peek_type(e);
            // (`return r;` with a `&u8[3] r` in a `u8[] fn`, in the second pass `return *r;`)
            let array = matches!(e.0, Expr::Deref(_)) && matches!(pt.base, Type::Array(_)) && self.view_elem(pt.base) == expected.base.elem() && self.behind_ref(&e.0);
            if !pt.is_unknown() && !pt.base.fits_into(expected.base) && (array || self.deref_coercion(pt.base, expected.base, false).is_some()) {
                ctx = Ctx::Bind;
            }
        }
        // `View { p = pl }`, `v.p = mut pl` with a field `&Player p;`: the `&` is missing.
        if let (Ctx::Own, Some((elem, mutable))) = (ctx, expected.base.amp()) {
            let bare = strip_marker(e);
            let of = self.expr_place(&bare.0).filter(|p| p.ty.base == elem && !elem.is_copy());
            if let (Some(_), Some(text)) = (of, place_text(&bare.0)) {
                self.err(&e.1, format!("a borrow `{expected}` is expected here, and a borrow is written with `&`"))
                    .label(format!("this is a `{elem}`"))
                    .help(format!("write `{}{text}`", if mutable { "&mut " } else { "&" }));
                self.origins = Vec::new();
                return expected;
            }
        }
        // An array (or a row of a 2D array) passed as a slice `T[]` is borrowed,
        // even when its elements are copied otherwise.
        let str_arg = std::mem::take(&mut self.str_arg);
        let ret_mut = std::mem::take(&mut self.ret_mut);
        let to_slice = matches!(expected.base, Type::Slice(_)) && ctx == Ctx::Bind;
        // (what a `&u8[3] r` borrows is lent, not the variable `r`)
        if to_slice && (expr_to_place(e).is_some() || self.behind_ref(&e.0)) && self.peek_type(e).base.amp().is_none() {
            self.borrow_copy_at = Some((e.1.start, e.1.end));
        }
        // `show(&[1, 2, 3])` for a `u8[]`: the numbers get their type from the slice.
        let hint = match (&e.0, expected.base) {
            (Expr::AddrOf { raw: false, .. }, Type::Slice(_)) => Ty::value(crate::types::intern_ref(expected.base, false)),
            _ => expected,
        };
        // `T fn get(this) { return this.item; }` with a `&mut T item`: what is behind it is
        // only read, so the borrow is lent on for reading.
        if ctx != Ctx::Own && !ret_mut && !is_mut_arg(&e.0) && hint.base.amp().is_none() && hint.base.ptr().is_none() && !hint.is_unknown() {
            self.ref_want = Some(((e.1.start, e.1.end), crate::types::intern_ref(hint.base, false)));
        }
        let mut found = self.check_expr(e, Some(hint), ctx);
        self.borrow_copy_at = None;
        if let (Type::Slice(_), Type::Array(_) | Type::Struct(_)) = (expected.base, found.base) {
            if expected.base.elem() == self.view_elem(found.base) {
                let reference = if found.is_ref() { found.reference } else { RefKind::Shared };
                found = Ty {
                    base: expected.base,
                    reference,
                };
            }
        }
        if let (Some((fe, fw)), Some((ee, ew))) = (found.base.ptr().or(found.base.amp()), expected.base.ptr()) {
            if fe == ee && !fw && ew {
                let what = match &e.0 {
                    Expr::AddrOf { inner, .. } => format!("write `&mut {}` to get a pointer you can write through", expr_text(&inner.0).unwrap_or("x".to_string())),
                    _ => format!("a `{found}` only reads; a `{expected}` is made with `&mut x` (the variable must be `mut`)"),
                };
                self.err(&e.1, "this pointer is read-only, but data must be written through it here")
                    .label(format!("expected `{expected}`, found `{found}`"))
                    .help(what);
                return expected;
            }
        }
        if !found.base.fits_into(expected.base) && self.ref_to_slice(e, found.base, expected.base) {
            return expected;
        }
        if !found.base.fits_into(expected.base) && !found.is_unknown() && !expected.is_unknown() {
            // Deref coercion, like Rust: `greet(name)` lends `*name` (a `string`)
            // when `String` has `impl Deref` with that target; `heal(mut b)` lends
            // `mut *b` through `DerefMut`. Put in by `lower`.
            // A new value (`own String::from("x")`) is lent only to a parameter,
            // for the call; a variable cannot keep a borrow of it.
            let lent_new = str_arg && matches!(&e.0, Expr::Own(i) if matches!(i.0, Expr::Call(..) | Expr::MethodCall { .. }));
            if ctx != Ctx::Own && (!matches!(e.0, Expr::Own(_)) || lent_new) {
                // (`return r;` with a `&mut Player r` in a `mut Player fn`)
                let mutable = is_mut_arg(&e.0) || (ret_mut && found.base.amp().is_some());
                // `return String::from("x")` in a `string fn`, `p.name = make()`:
                // the new value ends with the statement, a borrow of it cannot be kept
                // (Rust: "returns a value referencing data owned by the current function").
                let temp = !str_arg && !found.is_ref() && found.base.amp().is_none() && expr_to_place(e).is_none() && !matches!(e.0, Expr::Own(_));
                if temp && self.deref_coercion(found.base, expected.base, mutable).is_some() {
                    let keep = if ctx == Ctx::Return { "returned" } else { "kept" };
                    self.err(&e.1, format!("a borrow of a new value cannot be {keep}: `{expected}` would borrow this `{found}`, which ends at the end of the statement"))
                        .label(format!("new `{found}`, dropped here"))
                        .help(if ctx == Ctx::Return {
                            format!("return the new value itself: declare the function as `own {found} fn ...`, or return a borrow of a parameter")
                        } else {
                            format!("keep the new value in a variable first (`v := own ...;`), then lend it, or declare the place as `{found}`")
                        });
                    return expected;
                }
                if let Some(n) = self.deref_coercion(found.base, expected.base, mutable) {
                    self.coercions.insert((e.1.start, e.1.end), (n, mutable));
                    self.lent_carried.insert((e.1.start, e.1.end), self.origins.clone());
                    return Ty { base: expected.base, reference: if mutable { RefKind::Mut } else { RefKind::Shared } };
                }
            }
            self.note_lit(e, expected.base);
            if let Some(k) = self.lit_target.take() {
                if found.base.is_int() && expected.base.is_int() {
                    self.lit_found.push((k, found.base));
                }
            }
            let origins = self.take_origins();
            let help = match (expected.base, found.base) {
                (Type::Str, f) if self.is_text(f) && place_text(&e.0).is_some() => {
                    let name = place_text(&e.0).unwrap_or_default();
                    format!("a `{f}` is lent as `string` only to a parameter that reads text; to look at it here, borrow it as it is: `t := {name};`")
                }
                (Type::Str, f) if self.is_text(f) => {
                    "a `string` is borrowed text and cannot keep new text; declare it as `String`, e.g. `mut String text = own String::new();` or `text := own String::from(\"...\")` (a `String` can still be passed where a `string` is read)".to_string()
                }
                (Type::Str, f) if f.is_numeric() || f == Type::Bool => {
                    "Flint has no implicit conversions; turn it into text with `.toString()`".to_string()
                }
                (x, Type::Str) if x.is_numeric() || x == Type::Bool => {
                    format!("Flint has no implicit conversions; read a number from text with `{x}::parse(text)` – it gives a `Result`")
                }
                (_, Type::Result(id)) if result_types(id).0 == expected.base => {
                    "this may be an error: handle it with `match`, pass it on with `try`, or use `.or(default)`".to_string()
                }
                (x, f) if x.is_numeric() && f.is_numeric() => {
                    format!("Flint has no implicit conversions; convert it with a cast: `({x})value`")
                }
                (Type::Array(a), Type::Array(b)) if array_info(a).0 == array_info(b).0 => {
                    let (elem, n) = array_info(a);
                    format!(
                        "the length is part of an array's type: give exactly {n} values, or use `[value; {n}]`; a parameter `{elem}[] x` takes arrays of any length"
                    )
                }
                (x, Type::Ref(_)) if !matches!(x, Type::Ptr(_) | Type::Ref(_)) && matches!(e.0, Expr::AddrOf { .. }) => {
                    "`&` makes a borrow `&T`; to lend a value write just its name (`f(x)`, or `f(mut x)` to change it)".to_string()
                }
                (Type::Ref(a), Type::Ref(b)) if crate::types::ref_info(a).0 == crate::types::ref_info(b).0 => {
                    "this borrow only reads; a borrow for changing is made with `&mut x` (the variable must be `mut`)".to_string()
                }
                (Type::Ref(r), x) if crate::types::ref_info(r).0 == x && matches!(&e.0, Expr::Deref(p) if self.ref_root(&p.0).is_some()) => {
                    let Expr::Deref(p) = &e.0 else { unreachable!() };
                    let text = expr_text(&p.0).unwrap_or_else(|| "r".to_string());
                    format!("the borrow itself is needed here: write `{text}` without `*`")
                }
                (Type::Ref(a), Type::Ref(b)) if self.deref_coercion(crate::types::ref_info(b).0, crate::types::ref_info(a).0, false).is_some() => {
                    let of = match &e.0 {
                        Expr::AddrOf { inner, .. } => expr_text(&inner.0),
                        e => expr_text(e).map(|r| format!("*{r}")),
                    };
                    format!("borrow the value inside: `{}*{}`", if crate::types::ref_info(a).1 { "&mut " } else { "&" }, of.unwrap_or_else(|| "x".to_string()))
                }
                (Type::Ref(a), Type::Ref(b)) if crate::types::ref_info(a).1 && !crate::types::ref_info(b).1 && matches!(&e.0, Expr::AddrOf { inner, .. } if expr_text(&inner.0).is_some()) => {
                    let Expr::AddrOf { inner, .. } = &e.0 else { unreachable!() };
                    format!("borrow it for changing: `&mut {}`", expr_text(&inner.0).unwrap_or_default())
                }
                (Type::Ref(r), x) if crate::types::ref_info(r).0 == x || matches!(crate::types::ref_info(r).0, Type::Slice(s) if self.view_elem(x) == Some(crate::types::slice_elem(s))) => {
                    let text = expr_text(&e.0).unwrap_or_else(|| "x".to_string());
                    format!("a borrow is written with `&`: `{}{text}`", if crate::types::ref_info(r).1 { "&mut " } else { "&" })
                }
                (x, Type::Ref(r)) if crate::types::ref_info(r).0 == x => match &e.0 {
                    Expr::AddrOf { .. } => "`&` makes a borrow; here the value itself is needed, so write just its name".to_string(),
                    Expr::MutRef(p) => format!("write `mut *{}` to lend the value behind the borrow", place_string(p)),
                    e => format!("read the value behind the borrow with `*`: `*{}`", expr_text(e).unwrap_or_else(|| "r".to_string())),
                },
                (Type::Ptr(_), x) if !matches!(x, Type::Ptr(_)) => {
                    "a pointer is made with `&x` (read only) or `&mut x` (to write through it)".to_string()
                }
                (Type::Func(a), Type::Func(b)) if crate::types::fn_is_c(a) && !crate::types::fn_is_c(b) => {
                    "C calls only functions declared `extern \"C\"`: write a named function `extern \"C\" ... fn name(...) { ... }` (a lambda or a plain Flint function cannot be given to C)".to_string()
                }
                (Type::Func(a), Type::Func(b)) if !crate::types::fn_is_c(a) && crate::types::fn_is_c(b) => {
                    "this is a C function (`extern \"C\"`); the place needs a Flint function: change its type to `extern \"C\" ...`, or wrap the call in a Flint function".to_string()
                }
                (Type::Func(_), Type::Closure(id)) => {
                    let names: Vec<String> = crate::types::closure(id).captures.iter().map(|c| format!("`{}`", c.name)).collect();
                    format!("this lambda uses {} from outside, so it is not a plain function; a function that takes any function is declared with `<F>` and `where F : {}`", names.join(", "), expected.base.to_string().replacen(" fn(", " Fn(", 1))
                }
                (Type::Closure(_), Type::Closure(_) | Type::Func(_)) => {
                    "every lambda that uses variables from outside has a type of its own, also when the parameters and the result are the same".to_string()
                }
                (Type::Array(_), Type::Array(_)) => {
                    "lengths are written in index order: `i32[2][3]` is 2 rows of 3 values, made by `[0; 2, 3]` or `[[0; 3]; 2]`".to_string()
                }
                _ => "Flint has no implicit conversions between types".to_string(),
            };
            self.err(&e.1, "mismatched types")
                .label(format!("expected `{expected}`, found `{found}`"))
                .help(help);
            self.origins = origins;
        }
        found
    }

    fn check_expr(&mut self, e: &Spanned<Expr>, expected: Option<Ty>, ctx: Ctx) -> Ty {
        if let Some(t) = self.op_get(e, expected) {
            self.origins = Vec::new();
            return t;
        }
        let (mut t, mut origins) = self.check_expr_inner(e, expected, ctx);
        self.expr_types.note(e, t);
        if let Expr::Own(x) | Expr::MutOf(x) = &e.0 {
            // (`own f()` does not come here for `f()` itself.)
            self.expr_types.note(x, t);
        }
        if self.own_lit_site == Some((e.1.start, e.1.end)) {
            self.own_lit_ty = Some(t);
        }
        if t.base.amp().is_some() {
            self.amp_uses.insert((e.1.start, e.1.end));
        }
        if matches!(e.0, Expr::Var(_) | Expr::Field { .. } | Expr::Index { .. }) {
            self.note_one_access(e, t.base);
        }
        if t.is_ref() && ctx != Ctx::Bind {
            if matches!(ctx, Ctx::Own | Ctx::Return) {
                self.err(&e.1, "this is a borrow, but an owned value is needed here")
                    .label("borrowed, not owned")
                    .help("write `own ....copy()` to make your own copy");
            }
            t = Ty::value(t.base);
            origins.clear();
        }
        self.origins = origins;
        t
    }

    fn check_expr_inner(
        &mut self,
        e: &Spanned<Expr>,
        expected: Option<Ty>,
        ctx: Ctx,
    ) -> (Ty, Vec<Origin>) {
        let (expr, span) = e;
        let expected_value = expected.map(|t| t.base);
        if let Some(t) = expected_value.filter(|t| t.amp().is_some() || t.ptr().is_some()) {
            self.ref_want = Some(((span.start, span.end), t));
        }

        match expr {
            Expr::Spread(n) => {
                self.err(span, format!("`{n}...` gives the values of a pack only as the last argument of a call of a variadic function"));
                unknown()
            }
            Expr::HasTrait(_) => {
                self.err(span, "`const (T : Trait)` is a condition of `if`: `if const (T : Trait) { ... }`");
                unknown()
            }
            Expr::Int(text) => plain(self.int_literal(text, span, expected_value, false)),
            Expr::Float(text) => {
                let t = match expected_value {
                    Some(t) if t.is_float() => t,
                    _ => Type::F64,
                };
                self.lit_types.insert((span.start, span.end), t);
                let v = parse_float_literal(text);
                if v.is_infinite() || (t == Type::F32 && (v as f32).is_infinite()) {
                    self.err(span, format!("literal `{text}` does not fit into `{t}`"))
                        .label(format!("out of range for `{t}`"));
                }
                plain(t)
            }
            Expr::Bool(_) => plain(Type::Bool),
            Expr::Char(_) => plain(Type::Char),
            Expr::Str(_) => plain(Type::Str),
            Expr::Bytes(b) => plain(intern_array(Type::U8, b.len())),
            Expr::Var(name) if self.is_pack_var(name) => {
                self.err(span, format!("`{name}` holds any number of values of different types, so it cannot be used as one value"))
                    .help(format!("go through them with `foreach (a in {name}) {{ ... }}`, count them with `{name}.len`, or give them on with `f({name}...)`"));
                unknown()
            }
            Expr::Var(name) => self.use_var(name, span, ctx),
            Expr::Own(inner) => self.own_expr(inner, span, expected, ctx),
            Expr::MutRef(place) => match self.open_place(place) {
                Some(open) => self.check_expr_inner(&(Expr::MutOf(Box::new(open)), span.clone()), expected, ctx),
                None => match self.mut_through(&(place.to_expr().0, span.clone()), span, expected, ctx) {
                    Some(r) => r,
                    None => self.mut_ref(place, span, ctx),
                },
            },
            Expr::Legacy { msg, help, inner } => {
                self.err(span, msg.clone()).help(help.clone());
                // Check the meant expression; its errors would only repeat this one.
                let errors = self.errors.len();
                let t = self.check_expr(inner, expected, ctx);
                self.errors.truncate(errors);
                (t, self.take_origins())
            }

            Expr::Unary(UnOp::Neg, inner) => {
                if let Expr::Int(text) = &inner.0 {
                    return plain(self.int_literal(text, &inner.1, expected_value, true));
                }
                let t = self.check_expr(inner, expected, Ctx::Read);
                if let Some(r) = self.op_unary(t.base, false, span) {
                    return plain(r);
                }
                if !t.is_unknown() && !(t.base.is_signed_int() || t.base.is_float()) {
                    self.err(span, format!("cannot negate a value of type `{t}`"));
                }
                (t, Vec::new())
            }
            Expr::Unary(UnOp::Not, inner) => {
                // `!` is logical not on `bool` and flips every bit of an integer (like Rust).
                let want = expected.filter(|t| t.base == Type::Bool || t.base.is_int());
                let t = match want {
                    Some(w) => self.check_expr(inner, Some(Ty::value(w.base)), Ctx::Read),
                    None => self.check_expr(inner, None, Ctx::Read),
                };
                if t.is_unknown() {
                    return unknown();
                }
                if let Some(r) = self.op_unary(t.base, true, span) {
                    return plain(r);
                }
                if t.base != Type::Bool && !t.base.is_int() {
                    self.err(span, format!("`!` needs a `bool` or an integer, this is `{t}`"));
                    return unknown();
                }
                plain(t.base)
            }
            Expr::Unary(UnOp::Tilde, inner) => {
                self.check_expr(inner, None, Ctx::Read);
                self.err(span, "Flint has no `~` operator")
                    .help("to flip the bits of an integer write `!x` (like Rust)");
                unknown()
            }

            Expr::Cast { ty, inner } => plain(self.cast(ty, inner, span)),
            Expr::Binary(l, op, r) => plain(self.binary(l, *op, r, span, expected)),
            Expr::Ternary(c, a, b) => self.ternary(c, a, b, expected, ctx),
            Expr::Match { value, arms } => self.match_expr(value, arms, span, expected, ctx),
            Expr::Tuple(items) => self.tuple_lit(items, expected, ctx),
            Expr::Try(inner) => self.try_expr(inner, span, ctx, false, expected),
            Expr::Call(callee, args) if self.is_result_ctor(callee) => {
                self.result_ctor(callee, args, span, expected, ctx)
            }
            Expr::Call(..) => {
                self.call_expected = expected;
                self.check_call(e, ctx, None)
            }
            Expr::MutOf(inner) => match inner.0 {
                Expr::Call(..) | Expr::MethodCall { .. } => {
                    self.mut_wants_ref = expected_value.is_some_and(|t| t.amp().is_some());
                    let (t, o) = self.check_call(inner, ctx, Some(Mode::Mut));
                    self.lent_by_call(inner, t, o, span)
                }
                // `mut try s.getMut()`: the borrow for changing that the `Option` keeps.
                Expr::Try(ref value) => {
                    let (t, o) = self.try_expr(value, &inner.1, ctx, true, expected);
                    let (t, o) = self.lent_by_call(inner, t, o, span);
                    if t.reference != RefKind::Mut && !t.is_unknown() {
                        self.err(span, "this `try` does not give a borrow for changing").help("remove `mut`");
                    }
                    (t, o)
                }
                _ if ctx == Ctx::Bind && self.lends_through(inner, expected).is_some() => {
                    self.mut_through(inner, span, expected, ctx).unwrap_or_else(unknown)
                }
                // `inc(mut *r)`, `mut r.x`: the value behind a borrow `&mut T`.
                _ if self.behind_ref(&inner.0) => self.mut_behind_ref(inner, span, ctx),
                // `return (*p).value;` in a `mut` fn inside `unsafe`: a borrow for changing
                // the value behind a raw pointer (see `unsafe_ptr_borrow`).
                _ if !self.mut_arg && self.unsafe_depth > 0 && is_deref_place(&inner.0) && self.behind_raw_ptr(&inner.0) => {
                    let t = self.deref_place_type(inner, true);
                    self.unsafe_ptr_borrow(&inner.0, t, true, &inner.1).unwrap_or_else(unknown)
                }
                // `inc(mut *g)`: the value inside, lent for the call.
                Expr::Deref(_) if self.mut_arg => {
                    let t = self.deref_place_type(inner, true);
                    if t.is_unknown() {
                        return unknown();
                    }
                    (Ty { base: t.base, reference: RefKind::Mut }, Vec::new())
                }
                Expr::Deref(_) => {
                    let t = self.deref_place_type(inner, false);
                    let text = expr_text(&inner.0).unwrap_or_else(|| "*b".to_string());
                    if is_simple(t) {
                        self.err(span, format!("`{text}` is `{t}`, which cannot be borrowed into a variable"))
                            .label("simple values are not kept borrowed")
                            .help(format!("write `{text}` without `mut` to get a copy, or `&mut {text}` to keep a borrow; to change it, write to it directly (`{}`) or pass `mut {text}` to a `mut {t} x` parameter", direct_write(&text, t.base)));
                    } else {
                        self.err(span, "`mut` can lend a variable, or keep the borrow returned by a `mut` function")
                            .help("for a borrow for changing, use the wrapper's method (e.g. `mut b.getMut()` of a `Box`), or change it in place through `*`");
                    }
                    (t, Vec::new())
                }
                _ => {
                    self.err(span, "`mut` can lend a variable, or keep the borrow returned by a `mut` function")
                        .help("remove `mut`");
                    let t = self.check_expr(inner, expected, Ctx::Read);
                    (t, Vec::new())
                }
            },
            Expr::Lambda(f) => self.lambda(f, span),
            Expr::Array(items) => self.array_lit(items, expected, ctx, span),
            Expr::ArrayRepeat { value, counts } => self.array_repeat(value, counts, expected),
            Expr::Index { base, index } => {
                self.op_recvs.insert((base.1.start, base.1.end));
                self.index_expr(e, base, index, ctx)
            }
            Expr::Slice {
                base,
                lo,
                hi,
                inclusive,
                mutable,
            } => self.slice_expr(base, (lo, hi, *inclusive), *mutable, ctx, span),
            Expr::Undefined if self.asm_out => {
                // The value `asm` leaves in a register for `out(reg) x`: whatever `x` holds.
                let t = expected_value.unwrap_or(Type::Unknown);
                self.asm_out_ty = Some(t);
                (Ty::value(t), Vec::new())
            }
            Expr::Undefined => {
                self.no_undefined(span);
                unknown()
            }
            Expr::Dollar => {
                if self.dollar == 0 {
                    self.err(span, "`$` (the last index) can only be used inside `[ ]` of an array")
                        .help("e.g. `a[$]` is the last element, `a[1..$]` all but the first; use `a.len` elsewhere");
                    return unknown();
                }
                let t = match expected_value {
                    Some(t) if t.is_int() => t,
                    _ => Type::Usize,
                };
                self.lit_types.insert((span.start, span.end), t);
                plain(t)
            }
            Expr::StructLit { name, targs, fields } => self.struct_lit(name, targs, fields, span, expected),
            Expr::Field { base, field } if matches!(&base.0, Expr::Var(n) if self.is_pack_var(n)) => {
                if field.0 == "len" {
                    plain(Type::Usize)
                } else {
                    self.err(&field.1, format!("a pack has only `.len`, not `.{}`", field.0))
                        .help("go through the values with `foreach`");
                    unknown()
                }
            }
            Expr::Field { base, field } => {
                // `r.bits`: a field of the value itself, not of what `Get` gives.
                self.op_recvs.insert((base.1.start, base.1.end));
                let r = self.field_access(e, base, field, ctx);
                if !r.0.is_ref() && r.0.base.is_copy() && carries_borrow(r.0.base) {
                    let param = self.copied_from(e).filter(|&id| self.vars[id].param.is_some());
                    if param.is_some() {
                        self.field_contents.insert((span.start, span.end));
                    }
                }
                r
            }
            Expr::MethodCall { .. } => {
                self.call_expected = expected;
                self.check_call(e, ctx, None)
            }
            Expr::Variant { variant, .. } if variant.0 == "from" => self.check_call(e, ctx, None),
            Expr::Variant { ty, variant, args: VariantArgs::Tuple(a, _), .. } if self.is_enum_builtin(ty, variant) => {
                self.enum_builtin_static(&ty.0, Type::Enum(self.enum_ids[&ty.0]), variant, a, span, false)
            }
            Expr::Variant { ty, variant, args, .. } if !matches!(args, VariantArgs::Named(_)) && self.is_enum_fn(ty, variant) => {
                if matches!(args, VariantArgs::Tuple(..)) {
                    self.call_expected = expected;
                }
                self.check_call(e, ctx, None)
            }
            Expr::Variant { ty, targs, variant, fn_targs, args } => {
                if let Some(a) = fn_targs.first() {
                    if self.generic_enums.contains_key(&ty.0) {
                        self.err(&a.1, format!("the type arguments go after the enum: `{}<...>::{}`", ty.0, variant.0));
                    } else {
                        self.no_targs(&a.1, &format!("`{}::{}`", ty.0, variant.0), &variant.0);
                    }
                }
                self.variant_expr(ty, targs, variant, args, span, expected, ctx)
            }
            Expr::Path { ty, targs, name, .. } => self.path(ty, targs, name),
            Expr::GenericFn { name, .. } => {
                self.err(span, format!("`{}` with type arguments can only be called", name.0))
                    .help(format!("write `{}<...>(arguments)`; a generic function cannot be stored as a value (yet)", name.0));
                unknown()
            }
            Expr::IncDec { place, increment, prefix } => match self.open_place(place) {
                Some(open) => {
                    let e = Expr::DerefIncDec { target: Box::new(open), increment: *increment, prefix: *prefix };
                    self.check_expr_inner(&(e, span.clone()), expected, ctx)
                }
                None => match self.op_inc_dec(place, *increment, span) {
                    Some(t) => plain(t),
                    None => self.inc_dec(place, *increment, span),
                },
            },
            Expr::AddrOf { mutable, raw, inner } => self.addr_of(*mutable, *raw, inner, span, expected_value),
            Expr::PtrCast { ty, inner } => self.ptr_cast(ty, inner, span),
            Expr::Deref(_) => {
                let t = self.deref_place_type(e, false);
                if t.base.amp().is_some() && ctx != Ctx::Read {
                    return self.take_ref(e, t.base, expected_value);
                }
                if ctx == Ctx::Bind && (!t.is_copy() || self.forced_borrow(span)) && !t.is_unknown() && self.behind_ref(&e.0) {
                    return self.ref_borrow(e, t, false, span);
                }
                if !t.is_unknown() && !t.is_copy() && ctx != Ctx::Read {
                    if self.derefs.contains_key(&(span.start, span.end)) {
                        return self.keep_deref_value(e, t, ctx);
                    }
                    if ctx == Ctx::Bind {
                        if let Some(r) = self.unsafe_ptr_borrow(&e.0, t, false, span) {
                            return r;
                        }
                    }
                    self.deref_keep_err(span, t);
                }
                (t, Vec::new())
            }
            Expr::DerefIncDec { target, increment, .. } => {
                let op = if *increment { "++" } else { "--" };
                let open = self.open_expr(target);
                let t = self.deref_place_type(open.as_ref().unwrap_or(target), true);
                if !t.is_unknown() && !t.base.is_int() {
                    self.err(span, format!("`{op}` only works on integers, this is `{t}`"));
                    return unknown();
                }
                (t, Vec::new())
            }
        }
    }

    /// `Ok(...)` / `Err(...)` (unless a variable has that name).
    fn is_result_ctor(&self, callee: &Spanned<Expr>) -> bool {
        matches!(&callee.0, Expr::Var(n) if (n == "Ok" || n == "Err") && self.lookup(n).is_none())
    }

    /// `Ok(value)` / `Err(error)` – the `Result` type comes from where the value goes.
    fn result_ctor(
        &mut self,
        callee: &Spanned<Expr>,
        args: &[Spanned<Expr>],
        span: &Span,
        expected: Option<Ty>,
        ctx: Ctx,
    ) -> (Ty, Vec<Origin>) {
        let Expr::Var(name) = &callee.0 else { unreachable!() };
        let id = match expected.map(|t| t.base) {
            Some(Type::Result(id)) => id,
            Some(Type::Unknown) => {
                self.check_args_read(args);
                return unknown();
            }
            Some(other) => {
                self.check_args_read(args);
                self.err(span, "mismatched types")
                    .label(format!("expected `{other}`, found a `Result`"))
                    .help(format!("`{name}(...)` can only be used where a `Result` is expected"));
                return unknown();
            }
            None => {
                self.check_args_read(args);
                self.err(span, format!("cannot tell which `Result` type `{name}(...)` is"))
                    .help("write the type: `Result<i32, string> r = Ok(1);` – or return it from a function declared `own Result<i32, string> fn ...`");
                return unknown();
            }
        };
        let (ok, err) = result_types(id);
        let payload = if name == "Ok" { ok } else { err };
        // `Ok()` – success without a value, for `Result<void, E>`.
        if payload == Type::Void && args.is_empty() {
            return plain(Type::Result(id));
        }
        if payload == Type::Void {
            self.err(span, format!("`{name}()` takes no value here: the `Result` holds `void`"))
                .help(format!("write `{name}()`"));
            self.check_args_read(args);
            return plain(Type::Result(id));
        }
        if args.len() != 1 {
            self.err(span, format!("`{name}` takes 1 value, but {} were given", args.len()));
            self.check_args_read(args);
            return plain(Type::Result(id));
        }
        let actx = if ctx == Ctx::Return { Ctx::Return } else { Ctx::Own };
        self.check_expr_expect(&args[0], Ty::value(payload), actx);
        self.take_origins();
        plain(Type::Result(id))
    }

    /// `(a, b)` – the elements are stored in the tuple, so they must be owned
    /// (copy types, new values, `own x`).
    fn tuple_lit(&mut self, items: &[Spanned<Expr>], expected: Option<Ty>, ctx: Ctx) -> (Ty, Vec<Origin>) {
        let hints: Option<Vec<Type>> = match expected.map(|t| t.base) {
            Some(Type::Tuple(id)) => Some(tuple_elems(id)).filter(|h| h.len() == items.len()),
            _ => None,
        };
        let ectx = match ctx {
            Ctx::Return => Ctx::Return,
            Ctx::Read => Ctx::Read,
            _ => Ctx::Own,
        };
        let mut bases = Vec::new();
        let mut failed = false;
        for (i, item) in items.iter().enumerate() {
            let hint = hints.as_ref().map(|h| Ty::value(h[i]));
            let t = self.check_expr(item, hint, ectx);
            self.take_origins();
            if t.base == Type::Void {
                self.err(&item.1, "a `void` function call has no value to put into a tuple");
                failed = true;
            }
            failed |= t.is_unknown();
            bases.push(t.base);
        }
        if failed {
            return unknown();
        }
        plain(intern_tuple(bases))
    }

    /// `[1, 2, 3]` – the values are stored in the array, so they must be owned
    /// (copy types, new values, `own x`). The length comes from the count.
    fn array_lit(&mut self, items: &[Spanned<Expr>], expected: Option<Ty>, ctx: Ctx, span: &Span) -> (Ty, Vec<Origin>) {
        let (hint, want_len) = match expected.map(|t| t.base) {
            Some(Type::Array(id)) => {
                let (e, n) = array_info(id);
                (Some(e), Some(n))
            }
            Some(t @ Type::Slice(_)) => (t.elem(), None),
            _ => (None, None),
        };
        let ectx = match ctx {
            Ctx::Return => Ctx::Return,
            Ctx::Read => Ctx::Read,
            _ => Ctx::Own,
        };
        if items.is_empty() {
            return match hint {
                Some(e) => plain(intern_array(e, 0)),
                None => {
                    self.err(span, "cannot tell the element type of an empty array `[]`")
                        .help("write the type: `i32[0] a = [];`");
                    unknown()
                }
            };
        }
        // Without a hint, a value that is not a bare literal decides the type: `[1, x]`,
        // `[None, Some(3)]`.
        let mut failed = false;
        let elem = match hint {
            Some(e) => e,
            None => {
                let first = items
                    .iter()
                    .position(|i| !is_untyped_literal(&i.0) && !self.needs_context(&i.0))
                    .or_else(|| items.iter().position(|i| !self.needs_context(&i.0)))
                    .unwrap_or(0);
                let t = self.check_expr(&items[first], None, ectx);
                self.take_origins();
                if t.base == Type::Void {
                    self.err(&items[first].1, "a `void` function call has no value to put into an array");
                    failed = true;
                }
                for (i, item) in items.iter().enumerate() {
                    if i != first {
                        self.check_expr_expect(item, Ty::value(t.base), ectx);
                        self.take_origins();
                    }
                }
                if t.is_unknown() || failed {
                    return unknown();
                }
                if t.base.has_slice() {
                    self.err(span, "an array cannot hold slices")
                        .help("write the borrow with `&`: `&a[0..2]`, or store arrays with a length");
                    return unknown();
                }
                return plain(intern_array(t.base, items.len()));
            }
        };
        for item in items {
            let t = self.check_expr_expect(item, Ty::value(elem), ectx);
            self.take_origins();
            failed |= t.is_unknown();
        }
        if let Some(n) = want_len {
            if n != items.len() {
                let t = intern_array(elem, n);
                let sample = sample_value(elem);
                self.err(span, format!("`{t}` needs {n} values, but {} are given", items.len()))
                    .label(format!("{} values", items.len()))
                    .help(format!("give exactly {n} values; for the same value everywhere write `[{sample}; {n}]`"));
                return plain(t);
            }
        }
        if failed {
            return unknown();
        }
        plain(intern_array(elem, items.len()))
    }

    /// `[0; 100]`, `[0; 2, 3]` – the value copied into every element. Counts are
    /// constants (lengths are part of the type).
    fn array_repeat(&mut self, value: &Spanned<Expr>, counts: &[Spanned<Expr>], expected: Option<Ty>) -> (Ty, Vec<Origin>) {
        let mut lens = Vec::new();
        let mut failed = false;
        for c in counts {
            if let Expr::Var(n) = &c.0 {
                // A number parameter `N` comes before a global of that name.
                if self.lookup(n).is_none_or(|v| self.vars[v].global.is_some()) {
                    if let Some(GScope::Const(cid)) = self.find_gscope(n) {
                        if self.lambda_depth > 0 {
                            self.err(&c.1, format!("a lambda cannot use the number parameter `{n}` (yet)"));
                            failed = true;
                            continue;
                        }
                        self.param_counts.insert((c.1.start, c.1.end), n.clone());
                        lens.push(crate::types::PARAM_LEN + cid);
                        continue;
                    }
                }
            }
            let n = match self.const_int_expr(&c.0) {
                Some(n) => Some(n),
                None => match self.computed_length(c) {
                    Length::Number(n) => {
                        self.note_count(c, n);
                        Some(n)
                    }
                    Length::Other => None,
                    Length::Failed | Length::Open => {
                        failed = true;
                        continue;
                    }
                },
            };
            match n {
                Some(n) if (0..=i32::MAX as i128).contains(&n) => {
                    self.counts.insert((c.1.start, c.1.end), n as usize);
                    lens.push(n as usize)
                }
                Some(n) => {
                    self.err(&c.1, format!("an array cannot have {n} elements"))
                        .help(format!("the count must be between 0 and {}", i32::MAX));
                    failed = true;
                }
                None => {
                    self.check_expr(c, None, Ctx::Read);
                    self.take_origins();
                    self.err(&c.1, "the count in `[value; count]` must be known when the program is compiled")
                        .label("not a constant")
                        .help("the length of an array is fixed when the program is compiled: use a number or an integer constant, e.g. `[0; 100]`, `[0; MAX]`");
                    failed = true;
                }
            }
        }
        // The expected element type after taking away one level per count.
        let mut hint = expected.map(|t| t.base);
        for _ in counts {
            hint = hint.and_then(|t| t.elem());
        }
        if matches!(value.0, Expr::Undefined) {
            self.no_undefined(&value.1);
            return unknown();
        }
        let vt = self.check_expr(value, hint.map(Ty::value), Ctx::Read);
        self.take_origins();
        if vt.is_unknown() || failed {
            return unknown();
        }
        if vt.base == Type::Void {
            self.err(&value.1, "a `void` function call has no value to put into an array");
            return unknown();
        }
        if !vt.is_copy() {
            let help = match vt.base {
                Type::Struct(_) => format!("list the values with commas: `[a, b, c]` (each one a new value or `own x`), or make `{vt}` a `copy struct`"),
                _ => "list the values with commas: `[a, b, c]` (each one a new value or `own x`)".to_string(),
            };
            self.err(&value.1, format!("`[value; count]` copies the value, but `{vt}` is not copied automatically"))
                .help(help);
            return unknown();
        }
        let mut t = vt.base;
        for n in lens.into_iter().rev() {
            t = intern_array(t, n);
        }
        plain(t)
    }

    /// `a[i]` – an element. Read, it is a copy (copy types) or read only; bound,
    /// it is a borrow of the whole array.
    fn index_expr(&mut self, whole: &Spanned<Expr>, base: &Spanned<Expr>, index: &Spanned<Expr>, ctx: Ctx) -> (Ty, Vec<Origin>) {
        let part = self.enter_part(whole);
        let bt = self.check_expr(base, None, Ctx::Read);
        self.leave_part(part);
        self.take_origins();
        if let Some(n) = Self::ref_depth(bt.base) {
            // `r[i]` through a borrow: `(*r)[i]`.
            let open = self.open_ref(base, n);
            return self.index_expr(&(Expr::Index { base: Box::new(open.clone()), index: Box::new(index.clone()) }, whole.1.clone()), &open, index, ctx);
        }
        if !matches!(bt.base, Type::Array(_)) {
            // An indexer or a view of another type borrows the whole value.
            let packed = self.packed_expr(&base.0);
            self.unaligned(packed.filter(|_| matches!(bt.base, Type::Struct(_))), bt.base, &base.1, "borrow this value");
        }
        let Some(elem) = self.check_index(bt, index) else {
            return unknown();
        };
        if ctx == Ctx::Read || (elem.is_copy() && !self.forced_borrow(&whole.1)) {
            return (elem, Vec::new());
        }
        if elem.base.amp().is_some() {
            let want = self.wanted_ref(&whole.1);
            return self.take_ref(whole, elem.base, want);
        }
        // `this.map.table[i]` with a borrow `map` on the way (see `field_access`).
        if let Some(open) = self.open_expr(whole) {
            let Expr::Index { base, .. } = &open.0 else { unreachable!() };
            return self.index_expr(&open, base, index, ctx);
        }
        let text = place_text(&whole.0);
        match (ctx, self.expr_place(&whole.0)) {
            (Ctx::Bind, Some(info)) => self.bind_place(&info, &whole.1),
            _ if is_deref_place(&whole.0) => {
                if ctx == Ctx::Bind && self.behind_ref(&whole.0) {
                    return self.ref_borrow(whole, elem, false, &whole.1);
                }
                if ctx == Ctx::Bind {
                    if let Some(r) = self.unsafe_ptr_borrow(&whole.0, elem, false, &whole.1) {
                        return r;
                    }
                }
                self.deref_keep_err(&whole.1, elem);
                (elem, Vec::new())
            }
            (Ctx::Bind, None) => {
                if bt.is_ref() || matches!(base.0, Expr::Slice { .. } | Expr::Call(..) | Expr::MethodCall { .. }) {
                    // An element of a borrowed array (e.g. returned by a function).
                    return (elem, Vec::new());
                }
                self.err(&whole.1, "cannot borrow an element of a temporary array")
                    .help("store the array in a variable first");
                unknown()
            }
            _ => {
                let help = match text {
                    Some(t) => format!("use `own {t}.copy()`; an element cannot be taken out of an array"),
                    None => "use `.copy()`; an element cannot be taken out of an array".to_string(),
                };
                self.err(&whole.1, format!("cannot give away an element (type `{elem}`) of an array"))
                    .help(help);
                (elem, Vec::new())
            }
        }
    }

    /// `a[lo..hi]`, `mut a[lo..<hi]` – a borrow of a part of an array or slice.
    fn slice_expr(
        &mut self,
        base: &Spanned<Expr>,
        (lo, hi, inclusive): (&Spanned<Expr>, &Spanned<Expr>, bool),
        mutable: bool,
        ctx: Ctx,
        span: &Span,
    ) -> (Ty, Vec<Origin>) {
        // (`&[]` as a `&T[]`: its type is known only from the context)
        let literal = matches!(base.0, Expr::Array(_));
        if !literal && !matches!(base.0, Expr::Slice { .. }) && self.is_raw_ptr(base) {
            return self.ptr_slice(base, lo, hi, mutable, span);
        }
        if let Some(n) = self.expr_place(&base.0).and_then(|p| Self::ref_depth(p.ty.base)) {
            // `r[1..3]` through a borrow `&i32[8] r`: `(*r)[1..3]`.
            let open = self.open_ref(base, n);
            return self.slice_expr(&open, (lo, hi, inclusive), mutable, ctx, span);
        }
        // `text[a..b]` on a type with `impl Index<Range>` (not an array): a call
        // of its indexer with `Range { start = a, end = b + 1 }`, made by `lower`.
        if !mutable && !literal {
            let bt = self.peek_type(base);
            if let Some(out) = self.range_indexer(bt.base) {
                self.check_expr(base, None, Ctx::Read);
                self.take_origins();
                for x in [lo, hi] {
                    self.dollar += 1;
                    let t = self.check_expr_expect(x, Ty::value(Type::Usize), Ctx::Read);
                    self.dollar -= 1;
                    self.take_origins();
                    let _ = t;
                }
                if !self.has_len(bt.base) && (has_dollar(&lo.0) || has_dollar(&hi.0)) {
                    self.err(span, format!("`$` needs the length of `{}`, but it has no `impl Len`", bt.base))
                        .help("give the type `impl Len { usize fn len(this) { ... } }`");
                }
                if (has_dollar(&lo.0) || has_dollar(&hi.0)) && expr_to_place(base).is_none() && !matches!(&base.0, Expr::Deref(p) if expr_to_place(p).is_some()) {
                    self.err(&base.1, "`$` here needs a variable: the text would be computed twice")
                        .help("store it in a variable first, e.g. `t := ...; t[2..$]`");
                }
                self.op_uses.insert((span.start, span.end), op_traits::OpUse::RangeIndex);
                return (out, Vec::new());
            }
        }
        let temp_elem = std::mem::take(&mut self.temp_slice);
        let temp = temp_elem.is_some() && expr_to_place(base).is_none() && !self.behind_ref(&base.0) && !matches!(base.0, Expr::Slice { .. });
        // (a call may give a borrow, `s.bytes()[1..$]`, that is no temporary value)
        let call = matches!(base.0, Expr::Call(..) | Expr::MethodCall { .. });
        let temp = temp && (literal || !(self.peek_type(base).is_ref() || call && self.peek_type_in(base, Ctx::Bind).is_ref()));
        let (bt, origins) = if temp {
            let t = self.check_expr(base, temp_elem.flatten().map(|e| Ty::value(intern_slice(e))), Ctx::Read);
            self.take_origins();
            let origins = vec![Origin::Temp(base.1.clone())];
            (Ty { base: t.base, reference: if mutable { RefKind::Mut } else { RefKind::Shared } }, origins)
        } else if mutable {
            if ctx != Ctx::Bind {
                let msg = if ctx == Ctx::Read {
                    "`mut` lends a slice for changing, but here it is only read"
                } else {
                    "a slice only borrows, but here an owned value is needed"
                };
                self.err(span, msg).help("remove `mut`");
            }
            match (expr_to_place(base), &base.0) {
                (Some(place), _) => self.mut_ref(&place, &base.1, Ctx::Bind),
                (None, _) if self.behind_ref(&base.0) => {
                    let t = self.deref_place_type(base, true);
                    if t.is_unknown() {
                        return unknown();
                    }
                    self.ref_borrow(base, t, true, &base.1)
                }
                (None, Expr::Slice { .. }) => {
                    let mut e = base.clone();
                    if let Expr::Slice { mutable, .. } = &mut e.0 {
                        *mutable = true;
                    }
                    let t = self.check_expr(&e, None, Ctx::Bind);
                    (t, self.take_origins())
                }
                _ => {
                    self.check_expr(base, None, Ctx::Read);
                    self.take_origins();
                    self.err(&base.1, "`mut` can lend a part of an array variable only")
                        .help("store the array in a `mut` variable first");
                    (Ty::unknown(), Vec::new())
                }
            }
        } else {
            if expr_to_place(base).is_some() || self.behind_ref(&base.0) {
                self.borrow_copy_at = Some((base.1.start, base.1.end));
            }
            let t = self.check_expr(base, None, Ctx::Bind);
            self.borrow_copy_at = None;
            // `far()[1..$]` with a `&'a i32[] fn far()`: a borrow of a slice is the slice.
            let t = match t.base.amp() {
                Some((s @ Type::Slice(_), m)) => {
                    self.coercions.insert((base.1.start, base.1.end), (1, false));
                    Ty { base: s, reference: if m { RefKind::Mut } else { RefKind::Shared } }
                }
                _ => t,
            };
            (t, self.take_origins())
        };
        self.check_index_value(lo);
        self.check_index_value(hi);
        let Some(elem) = self.view_elem(bt.base) else {
            if !bt.is_unknown() {
                self.err(&base.1, format!("only arrays can be sliced with `[a..b]`, this is `{bt}`"));
            }
            return unknown();
        };
        if !bt.is_ref() && !bt.is_unknown() {
            self.err(&base.1, "cannot take a slice of a temporary array")
                .help("store the array in a variable first");
            return unknown();
        }
        if let Some(id) = Self::known_len_array(bt.base) {
            // Ends known while compiling must fit the array.
            let len = array_info(id).1 as i128;
            let l = const_index(&lo.0, len - 1);
            let h = const_index(&hi.0, len - 1).map(|h| if inclusive { h + 1 } else { h });
            let op = if inclusive { ".." } else { "..<" };
            if let Some(l) = l.filter(|l| *l < 0 || *l > len) {
                self.err(&lo.1, format!("the slice starts at {l}, outside of `{bt}`"))
                    .help(format!("valid indexes are 0 to {}", len - 1));
            } else if let Some(h) = h.filter(|h| *h < 0 || *h > len) {
                let shown = if inclusive { h - 1 } else { h };
                self.err(&hi.1, format!("the slice ends at {shown}, outside of `{bt}`"))
                    .help(format!("`{op}` {}; the last index is {} (`$`)", if inclusive { "includes the end" } else { "stops before the end" }, len - 1));
            } else if let (Some(l), Some(h)) = (l, h) {
                if l > h {
                    self.err(span, format!("the slice starts at {l} but ends before it"))
                        .help("write the smaller index first");
                }
            }
        }
        let t = Ty {
            base: intern_slice(elem),
            reference: if mutable { RefKind::Mut } else { RefKind::Shared },
        };
        (t, origins)
    }

    /// `try value` – the value of an `Ok`; an `Err` is returned to the caller at once.
    /// `marked`: it is written `mut try value`.
    fn try_expr(&mut self, inner: &Spanned<Expr>, span: &Span, ctx: Ctx, marked: bool, expected: Option<Ty>) -> (Ty, Vec<Origin>) {
        let optional = marked || ctx == Ctx::Read || self.marker_optional == Some((span.start, span.end));
        // An `Option` that keeps a borrow for reading is copied, like Rust's `Option<&T>`.
        let copied = matches!(&inner.0, Expr::Var(n) if self.lookup(n).is_some_and(|id| {
            matches!(self.option_inner(self.vars[id].ty.base), Some(Type::Borrow(b)) if !crate::types::borrow_info(b).1)
        }));
        let t = if copied {
            let t = self.check_expr(inner, None, Ctx::Read);
            self.take_origins();
            t
        } else {
            // `i32 x = try read();`: what the call must give (see `tried`).
            let calls = matches!(&inner.0, Expr::MethodCall { .. }) || matches!(&inner.0, Expr::Call(f, _) if !self.is_result_ctor(f));
            // Its error is the one that this function returns, `try` does not change it.
            let error = match self.ret_ty.base {
                Type::Result(id) => crate::types::result_types(id).1,
                _ => Type::Unknown,
            };
            let expected = expected.filter(|t| calls && !t.is_unknown()).map(|t| Ty::value(intern_result(t.base, error)));
            self.consume_as(inner, "`try`", expected)
        };
        // `try` may return from the function here.
        self.check_clean_up(&|_| true);
        if let Some(value) = self.option_inner(t.base) {
            // `try` on an `Option`: the value of `Some`; `None` is returned from the function.
            let ret = self.ret_ty;
            if !ret.is_unknown() && self.option_inner(ret.base).is_none() {
                let what = if ret.base == Type::Void { "returns nothing".to_string() } else { format!("returns `{ret}`") };
                let e = self.err(&inner.1, format!("`try` passes `None` on to the caller, but this function {what}"));
                if matches!(ret.base, Type::Result(_)) {
                    e.label("`try` on an `Option` needs a function that returns an `Option`");
                }
                e.help("handle it here with `match` or `.or(default)`, or make the function return an `Option<...>`");
            }
            if let Type::Borrow(b) = value {
                // `l := try s.get();`: the borrow the `Option` keeps, like `s.get().unwrap()`.
                let (base, mutable) = crate::types::borrow_info(b);
                if mutable && !optional {
                    self.err(span, "this `try` gives a borrow for changing, so it must be marked `mut`")
                        .help("write `mut try ...`");
                }
                self.kept_borrows.insert((span.start, span.end));
                return (Ty { base, reference: if mutable { RefKind::Mut } else { RefKind::Shared } }, self.carried(inner));
            }
            return plain(value);
        }
        let (ok, err) = match t.base {
            Type::Result(id) => result_types(id),
            Type::Unknown => return unknown(),
            _ => {
                self.err(&inner.1, format!("`try` works on `Result` and `Option` values, this is `{t}`"))
                    .help("remove `try`");
                return unknown();
            }
        };
        let ret = self.ret_ty;
        match ret.base {
            Type::Unknown => {}
            _ if self.option_inner(ret.base).is_some() => {
                self.err(&inner.1, "`try` on a `Result` passes the error on, but this function returns an `Option`")
                    .help("turn it into a value first, e.g. with `.or(default)`, or handle it with `match`");
            }
            Type::Result(rid) => {
                let (_, rerr) = result_types(rid);
                if rerr != err {
                    self.err(&inner.1, format!("`try` passes the error on, but this function returns errors of type `{rerr}`, not `{err}`"))
                        .help("handle this error here with `match (...) { Ok(v) => { ... } Err(e) => { ... } }`");
                }
            }
            _ => {
                let what = if ret.base == Type::Void { "returns nothing".to_string() } else { format!("returns `{ret}`") };
                self.err(&inner.1, format!("`try` passes the error on to the caller, but this function {what}"))
                    .help(format!("handle the error here with `match` or `.or(default)`, or make the function return `Result<..., {err}>`"));
            }
        }
        plain(ok)
    }

    /// `i++`, `--p.x`: the place must be a changeable integer.
    fn inc_dec(&mut self, place: &Place, increment: bool, span: &Span) -> (Ty, Vec<Origin>) {
        let op = if increment { "++" } else { "--" };
        let Some(info) = self.resolve_place_mut(place) else {
            return unknown();
        };
        let root = info.root;
        let text = place_string(place);
        let ty = info.ty;
        if !ty.is_unknown() && !ty.base.is_int() && ty.base.ptr().is_none() {
            self.err(span, format!("`{op}` only works on integers and pointers, this is `{ty}`"))
                .help(if ty.base.is_float() { "write `x += 1.0;` for floating point numbers" } else { "" });
            return unknown();
        }
        if self.check_changeable(root, span, &format!("change `{text}`")) {
            self.access_part(root, &info.part, Access::Write, span);
        }
        (ty, Vec::new())
    }

    /// `(T)x` – a C#-style cast between number types (and from `bool` to an integer).
    fn cast(&mut self, (to_name, to_span): &Spanned<String>, inner: &Spanned<Expr>, span: &Span) -> Type {
        if let Some(&eid) = self.enum_ids.get(to_name) {
            return self.cast_to_enum(eid, inner, span);
        }
        let Some(to) = Type::from_name(to_name) else {
            self.err(to_span, format!("cannot find type `{to_name}`"));
            self.check_expr(inner, None, Ctx::Read);
            return Type::Unknown;
        };
        // A literal takes the target type when it can (`(i64)5000000000`, `(f32)0.1`).
        let lit_expected = match &inner.0 {
            Expr::Int(_) => to.is_int(),
            Expr::Unary(UnOp::Neg, i) if matches!(i.0, Expr::Int(_)) => to.is_int(),
            Expr::Float(_) => to.is_float(),
            Expr::Unary(UnOp::Neg, i) if matches!(i.0, Expr::Float(_)) => to.is_float(),
            _ => false,
        };
        let mut expected = lit_expected.then(|| Ty::value(to));
        if to == Type::Char && matches!(inner.0, Expr::Int(_)) {
            // `(char)65`: the number is a `u8` (like Rust's `65u8 as char`).
            expected = Some(Ty::value(Type::U8));
        }
        let from = self.check_expr(inner, expected, Ctx::Read).base;
        if from == Type::Unknown {
            return to;
        }
        let ok_target = to.is_numeric() || to == Type::Bool || to == Type::Char;
        if !ok_target {
            let e = self.err(to_span, format!("cannot cast to `{to}`"));
            e.label("casts work only between number types");
            if to == Type::Str {
                e.help("to turn a value into text, write `x.toString()`");
            }
            return if to == Type::Void { Type::Unknown } else { to };
        }
        if let Type::Enum(eid) = from {
            let ename = self.enums[&eid].name.clone();
            if self.enums[&eid].has_data {
                self.err(span, format!("cannot cast `{ename}` to `{to}`: its variants carry data, so they have no numbers"))
                    .help("read the data with `match`");
            } else if !to.is_int() {
                let repr = self.enums[&eid].repr;
                self.err(span, format!("cannot cast `{ename}` to `{to}`"))
                    .label("an enum can be cast only to an integer type")
                    .help(format!("e.g. `({repr})x`"));
            }
            return to;
        }
        let allowed = from == to
            || (from.is_numeric() && to.is_numeric())
            || (from == Type::Bool && to.is_int())
            // `(u32)c` – the number of a character; `(char)b` only from a byte (as in Rust).
            || (from == Type::Char && to.is_int())
            || (from == Type::U8 && to == Type::Char)
            // `(usize)p` – the address of a pointer (safe, as in Rust).
            || (matches!(from, Type::Ptr(_)) && to.is_int());
        if allowed {
            return to;
        }
        let e = self.err(span, format!("cannot cast `{from}` to `{to}`"));
        if from == Type::Str && to != Type::Bool {
            e.label("text is not a number")
                .help(format!("to read a number from text, write `{to}::parse(text)`; it gives a `Result`"));
        } else if from == Type::Str {
            e.label("text is not a bool")
                .help("to read a bool from text, write `bool::parse(text)`; it gives a `Result`");
        } else if from.is_numeric() && to == Type::Char {
            e.label("only a `u8` can be cast to `char`; not every number is a character")
                .help("use `char::fromU32(n)`; it gives an `Option<char>`");
        } else if from == Type::Char {
            e.label("a `char` can be cast only to an integer type")
                .help("e.g. `(u32)c`");
        } else if from.is_numeric() && to == Type::Bool {
            e.label("a number is not a bool")
                .help("compare instead, e.g. `x != 0`");
        } else if matches!(from, Type::Ptr(_)) {
            e.label("a pointer can be cast only to an integer type (its address) or to another pointer type")
                .help("e.g. `(usize)p`");
        } else if let Some((elem, _)) = from.amp() {
            let text = expr_text(&inner.0);
            e.label("this is a borrow, not a number");
            e.help(match &inner.0 {
                Expr::AddrOf { mutable, inner, .. } => {
                    let x = expr_text(&inner.0).unwrap_or_else(|| "x".to_string());
                    format!("for the address write `({to})&raw {} {x}`", if *mutable { "mut" } else { "const" })
                }
                _ => format!("cast the value behind it: `({to})*{}`; for the address cast it to a pointer first (`(*const {elem})`)", text.unwrap_or_else(|| "r".to_string())),
            });
        } else if from == Type::Bool && to.is_float() {
            e.label("a bool can be cast only to an integer type")
                .help("write `b ? 1.0 : 0.0`");
        } else {
            e.label("casts work only between number types (and from `bool` to an integer)");
        }
        to
    }

    fn int_literal(&mut self, text: &str, span: &Span, expected: Option<Type>, negative: bool) -> Type {
        let t = match expected {
            Some(t) if t.is_int() => t,
            _ => Type::I32,
        };
        self.lit_types.insert((span.start, span.end), t);
        let sign = if negative { "-" } else { "" };
        match parse_int_literal(text) {
            None => {
                self.err(span, format!("integer literal `{text}` is too large"));
            }
            Some(v) => {
                if t.is_unsigned_int() && negative {
                    self.err(span, format!("cannot use a negative value for unsigned type `{t}`"));
                } else {
                    let fits = if t.is_signed_int() {
                        let (min, max) = t.signed_bounds();
                        if negative {
                            v <= min.unsigned_abs()
                        } else {
                            v <= max as u128
                        }
                    } else {
                        v <= t.unsigned_max()
                    };
                    if !fits {
                        self.err(span, format!("literal `{sign}{text}` does not fit into `{t}`"))
                            .label(format!("out of range for `{t}`"));
                    }
                }
            }
        }
        t
    }


    /// Whether `name` is a pack parameter (`args` of `Args... args`) of the function being checked.
    fn is_pack_var(&self, name: &str) -> bool {
        !self.pack_vars.is_empty() && self.lookup(name).is_some_and(|id| self.pack_vars.contains(&id))
    }

    /// Reports an `unsafe fn` used as a value: who gets it could call it without `unsafe`.
    fn unsafe_value(&mut self, name: &str, span: &Span) -> bool {
        if std::mem::take(&mut self.in_callee) || !self.unsafe_fns.contains(name) {
            return false;
        }
        let short = name.rsplit("::").next().unwrap_or(name).to_string();
        self.err(span, format!("`{short}` is an `unsafe fn`, so it can only be called"))
            .help("whoever gets it as a value could call it without `unsafe`; wrap it in a lambda or a function that does the `unsafe` call");
        true
    }

    fn use_var(&mut self, name: &str, span: &Span, ctx: Ctx) -> (Ty, Vec<Origin>) {
        if let (Some(limit), Some(id)) = (self.const_block_vars, self.lookup(name)) {
            if id < limit && self.vars[id].global.is_none() && !self.const_param_vars.contains(&id) || self.const_pack_items.contains(&id) {
                self.err(span, format!("`{name}` is a value of the running program, so a `const {{ }}` block cannot use it"))
                    .label("known only when the program runs")
                    .help("a `const { }` block runs when compiling; it can use `const` values, `const` parameters and `args.len`");
                return unknown();
            }
        }
        // (A global of the main file is not seen in other modules: `N` in std is their own.
        // The hidden global of `&5` is in the module that uses it.)
        let own = |c: &Checker, v: usize| c.vis.module_at(c.vars[v].decl.start) == c.vis.module_at(span.start);
        let Some(id) = self.lookup(name).filter(|&v| self.vars[v].global.is_none() || !self.main_fn_hidden(name, span) || own(self, v)) else {
            if let Some(GScope::Const(c)) = self.find_gscope(name) {
                return self.use_const_param(c, name, span);
            }
            if self.generic_fns.contains_key(name) {
                self.err(span, format!("`{name}` is a generic function, so it can only be called"))
                    .help(format!("call it: `{name}(...)`; storing a generic function as a value is not supported (yet)"));
                return unknown();
            }
            // A named function used as a value.
            if self.c_fns.contains(name) && !std::mem::take(&mut self.in_callee) {
                self.err(span, format!("the C function `{name}` can only be called"))
                    .help(format!("call it inside `unsafe {{ }}`: `{name}(...)`; wrap it in a Flint function to use it as a value"));
                return unknown();
            }
            if self.unsafe_value(name, span) {
                return unknown();
            }
            if let Some(t) = self.fn_types.get(name).copied() {
                return (t, Vec::new());
            }
            self.missing_var(name, span);
            return unknown();
        };
        let ty = self.vars[id].ty;
        let base = Ty::value(ty.base);
        let part = self.part_hint.remove(&(span.start, span.end)).unwrap_or_default();
        let want = self.wanted_ref(span);
        if !self.check_part_not_moved(id, &part, span, false) {
            return (base, Vec::new());
        }
        self.const_global_use(id, span);
        if let Some(kind) = self.vars[id].global {
            if ctx != Ctx::Read && matches!(ty.base, Type::Slice(_)) && self.lasting(id) {
                // The array it borrows lives as long as the program (Rust's `&'static [T]`).
                return (Ty { base: ty.base, reference: RefKind::Shared }, Vec::new());
            }
            if kind == GlobalKind::Const && ctx != Ctx::Read {
                // The value is put in here: every use is a new value.
                return (base, Vec::new());
            }
            if matches!(ctx, Ctx::Own | Ctx::Return) && !base.is_copy() && !base.is_unknown() {
                self.global_give_away(id, span);
                return (base, Vec::new());
            }
        }
        match ctx {
            Ctx::Read => {
                let part = self.part_at(span);
                self.access_part(id, &part, Access::Read, span);
                (base, Vec::new())
            }
            _ if matches!(base.base.amp(), Some((_, true))) => self.take_ref(&(Expr::Var(name.to_string()), span.clone()), base.base, want),
            Ctx::Bind => self.bind_place(&PlaceInfo { root: id, part: Vec::new(), ty: base, via_borrow: false, via_read: false, packed: None }, span),
            Ctx::Own | Ctx::Return => {
                if base.is_copy() {
                    self.access(id, Access::Read, span);
                    return (base, Vec::new());
                }
                if ty.is_ref() {
                    let help = if ctx == Ctx::Return {
                        format!("return a copy with `own {name}.copy()`, or remove `own` from the return type to return the borrow")
                    } else {
                        format!("make your own copy with `own {name}.copy()`")
                    };
                    self.err(span, format!("`{name}` is only borrowed, so it cannot be given away"))
                        .label("an owned value is needed here")
                        .help(help);
                    return (base, Vec::new());
                }
                if ctx == Ctx::Return {
                    // `return x;` gives a local owner away implicitly: it ends anyway.
                    self.access(id, Access::Move, span);
                    self.states[id] = VarState::Moved(span.clone());
                    self.moves.insert((span.start, span.end));
                    return (base, Vec::new());
                }
                self.access(id, Access::Read, span);
                self.err(span, format!("storing `{name}` here would give it away"))
                    .label("an owned value is needed here")
                    .help(format!("write `own {name}` to give it away, or `own {name}.copy()` to keep yours"));
                (base, Vec::new())
            }
        }
    }

    /// A call, with its marker: `own f(...)` keeps a new value, `mut f(...)` keeps
    /// a borrow for changing. The marker must match how the function returns.
    fn check_call(&mut self, e: &Spanned<Expr>, ctx: Ctx, marker: Option<Mode>) -> (Ty, Vec<Origin>) {
        if let Expr::Variant { ty, targs, variant, fn_targs, args } = &e.0 {
            let owner = self.enum_ids.get(&ty.0).filter(|_| self.is_enum_fn(ty, variant)).map(|&id| Type::Enum(id));
            if let Some(named) = owner.and_then(|t| self.pick_same(t, variant, false)) {
                let call = Expr::Variant { ty: ty.clone(), targs: targs.clone(), variant: named, fn_targs: fn_targs.clone(), args: args.clone() };
                return self.check_call(&(call, e.1.clone()), ctx, marker);
            }
        }
        // Read before the arguments are checked: they set it for themselves.
        let optional = ctx == Ctx::Read || self.marker_optional == Some((e.1.start, e.1.end));
        let chain = std::mem::take(&mut self.chain_recv);
        // `inc(mut c.at(0))` may keep a borrowed number, a variable may not.
        let lends_number = self.mut_arg;
        let wants_ref = std::mem::take(&mut self.mut_wants_ref);
        let (t, o) = match &e.0 {
            Expr::Call(callee, args) => self.call(callee, args, &e.1),
            Expr::MethodCall { recv, method, targs, args, path, of } => {
                let expected = self.call_expected.take();
                let out = match of {
                    Some(of) => self.trait_method_call(of, recv, method, targs, args, &e.1, expected),
                    None => self.method_call(recv, method, targs, args, *path, &e.1, expected),
                };
                // (after another error the call has no type)
                if let (Some(a), false) = (targs.first(), out.0.is_unknown() || self.targs_used.contains(&(method.1.start, method.1.end))) {
                    self.no_targs(&a.1, &format!("method `{}`", crate::ast::base_method_name(&method.0)), &method.0);
                }
                out
            }
            Expr::Variant { ty, args, variant, .. } if variant.0 == "from" => self.enum_from(ty, args, &e.1),
            Expr::Variant { ty, targs, variant, fn_targs, args } => {
                let expected = self.call_expected.take();
                self.check_method_vis(&ty.0, variant);
                match args {
                    VariantArgs::Tuple(a, _) => self.enum_static_call(ty, targs, variant, fn_targs, a, &e.1, expected),
                    _ => self.enum_fn_value(ty, targs, variant),
                }
            }
            _ => unreachable!("only calls"),
        };
        if t.is_unknown() || t.base == Type::Void {
            return (t, o);
        }
        if t.reference == RefKind::Mut && t.is_copy() && marker != Some(Mode::Mut) && !chain {
            // `mut i32 fn` used as a value: the number is copied.
            self.value_results.insert((e.1.start, e.1.end));
            return (Ty::value(t.base), Vec::new());
        }
        let number_kept = t.reference == RefKind::Mut && is_simple(t) && marker == Some(Mode::Mut) && !lends_number;
        let text = match &e.0 {
            Expr::Call(callee, _) => match &callee.0 {
                // A library function is shown by its name (`format`, not `std::heap::format`).
                Expr::Var(n) if n.starts_with("std::") => format!("{}(...)", n.rsplit("::").next().unwrap_or(n)),
                Expr::Var(n) => format!("{n}(...)"),
                Expr::Path { ty, name, .. } => format!("{}::{}(...)", ty.0, name.0),
                Expr::GenericFn { name, .. } => format!("{}(...)", name.0),
                _ => "...(...)".to_string(),
            },
            Expr::MethodCall { recv, method, path, .. } => {
                let r = place_text(&recv.0).unwrap_or_else(|| "...".to_string());
                if method.0 == "copy" {
                    format!("{r}.copy()")
                } else {
                    format!("{r}{}{}(...)", if *path { "::" } else { "." }, method.0)
                }
            }
            Expr::Variant { ty, variant, .. } => format!("{}::{}(...)", ty.0, variant.0),
            _ => unreachable!(),
        };
        let gives_new = !t.is_ref() && !t.is_copy() && t.base.amp().is_none();
        match marker {
            None => {
                if optional {
                } else if gives_new && is_const_call(&e.0) {
                    // `x := T::ORIGIN;`: like every `const`, it is a new value without `own`.
                    self.op_uses.insert((e.1.start, e.1.end), op_traits::OpUse::OwnConst);
                } else if gives_new {
                    self.err(&e.1, format!("`{text}` gives a new value, so the call must be marked `own`"))
                        .label("a new value is kept here")
                        .help(format!("write `own {text}`"));
                } else if t.reference == RefKind::Mut {
                    self.err(&e.1, format!("`{text}` returns a borrow for changing, so the call must be marked `mut`"))
                        .help(format!("write `mut {text}`"));
                }
            }
            Some(Mode::Own) if !gives_new => {
                if t.is_copy() {
                    self.err(&e.1, format!("`own` is not needed: `{}` is copied automatically", t.base))
                        .help(format!("write just `{text}`"));
                } else {
                    self.err(&e.1, format!("`{text}` returns a borrow, not a new value"))
                        .help(format!("remove `own`; for your own copy write `own {text}.copy()`"));
                }
                return (Ty::value(t.base), Vec::new());
            }
            Some(Mode::Mut) if number_kept => {
                self.err(&e.1, format!("`{text}` gives `{}`, which cannot be borrowed into a variable", t.base))
                    .label("simple values are not kept borrowed")
                    .help(format!("write `{text}` without `mut` to get a copy; to change it, pass `mut {text}` to a `mut {} x` parameter", t.base));
                return (Ty::value(t.base), Vec::new());
            }
            // `mut l.getMut(0).unwrap()`: the value behind the `&mut T` (see `lent_by_call`).
            Some(Mode::Mut) if matches!(t.base.amp(), Some((_, true))) && !wants_ref => {}
            Some(Mode::Mut) if t.reference != RefKind::Mut => {
                self.err(&e.1, format!("`{text}` does not return a borrow for changing"))
                    .help(format!("remove `mut` – write just `{text}`"));
            }
            _ => {}
        }
        (t, o)
    }

    /// `own x` gives a variable away; `own <temporary>` (e.g. `own b.copy()`)
    /// is simply the new value.
    fn own_expr(&mut self, inner: &Spanned<Expr>, span: &Span, expected: Option<Ty>, ctx: Ctx) -> (Ty, Vec<Origin>) {
        // `own Point.origin()` – explain the old form once, then check `own` on what was meant.
        if let Expr::Legacy { msg, help, inner: meant } = &inner.0 {
            self.err(&inner.1, msg.clone()).help(help.clone());
            let errors = self.errors.len();
            let r = self.own_expr(meant, span, expected, ctx);
            self.errors.truncate(errors);
            return r;
        }
        let text = place_text(&inner.0).unwrap_or_else(|| "...".to_string());
        if let Some((kind, lit)) = self.literal_kind(&inner.0) {
            // `p := own Player { ... }` – a new value gets its owner.
            let at_site = self.own_lit_site == Some((span.start, span.end));
            self.own_lit_site = None;
            let (t, o) = if matches!(inner.0, Expr::Call(..)) {
                self.check_expr_inner(inner, expected, ctx)
            } else {
                let t = self.check_expr(inner, expected, ctx);
                (t, self.take_origins())
            };
            if t.is_unknown() {
            } else if t.is_copy() {
                self.err(span, format!("`own` is not allowed here: `{}` is a copy type, its values are simply copied", t.base))
                    .help(format!("write just `{lit}`"));
            } else if ctx == Ctx::Return {
                self.err(span, "`own` is not written at `return`: the function already says that it gives a new value")
                    .help(format!("write `return {lit};`"));
            } else if !at_site {
                self.err(span, format!("`own` is written only before a {kind} that gets an owner"))
                    .label("this value has no owner of its own here")
                    .help(format!("write just `{lit}`; `own` goes before the outermost literal stored in a variable or field, or given to an `own` parameter"));
            }
            return (t, o);
        }
        if let Expr::Call(..) | Expr::MethodCall { .. } = inner.0 {
            self.call_expected = expected;
            return self.check_call(inner, ctx, Some(Mode::Own));
        }
        if matches!(&inner.0, Expr::Variant { variant, .. } if variant.0 == "from") {
            return self.check_call(inner, ctx, Some(Mode::Own));
        }
        if let Expr::Variant { ty, variant, args: VariantArgs::Tuple(..), .. } = &inner.0 {
            if self.is_enum_fn(ty, variant) {
                self.call_expected = expected;
                return self.check_call(inner, ctx, Some(Mode::Own));
            }
        }
        if ctx == Ctx::Read {
            self.err(span, "`own` is only for giving a value away")
                .label("this value is only read here")
                .help(format!("reading is never marked; write just `{text}`"));
            return (self.check_expr(inner, expected, Ctx::Read), Vec::new());
        }
        let (name, nspan) = match &inner.0 {
            Expr::Var(n) => (n.clone(), inner.1.clone()),
            Expr::Field { .. } => {
                // `own p.name`: the field is given away (a partial move, like Rust).
                let errors = self.errors.len();
                let t = self.peek_type_in(inner, Ctx::Read);
                if self.errors.len() == errors && !t.is_unknown() {
                    if t.is_copy() {
                        self.err(span, format!("`own` is not needed: `{t}` is copied automatically"))
                            .help(format!("write just `{text}`"));
                    } else {
                        self.move_field(inner, span, false);
                    }
                }
                return (Ty::value(t.base), Vec::new());
            }
            Expr::Index { .. } => {
                let t = self.check_expr(inner, expected, Ctx::Read);
                if !t.is_copy() || t.is_unknown() {
                    self.err(span, format!("cannot give away `{text}`: a single element cannot be taken out of an array"))
                        .help(format!("give away a copy: `own {text}.copy()`, or put another value in its place: `mem::replace(mut {text}, own ...)`"));
                } else {
                    self.err(span, format!("`own` is not needed: `{t}` is copied automatically"))
                        .help(format!("write just `{text}`"));
                }
                return (t, Vec::new());
            }
            Expr::Deref(_) => {
                // `own *b`: a wrapper keeps its value; `own *p` through a pointer.
                let t = self.check_expr(inner, expected, Ctx::Own);
                return (t, self.take_origins());
            }
            Expr::Slice { .. } => {
                let t = self.check_expr(inner, None, Ctx::Read);
                self.err(span, "a slice only borrows a part of an array, it cannot be given away")
                    .help("remove `own`");
                return (t, Vec::new());
            }
            _ => {
                self.err(span, "`own` is not needed: this is already a new value")
                    .help("remove `own`; only variables and calls of `own` functions are marked");
                let t = self.check_expr(inner, expected, ctx);
                return (t, self.take_origins());
            }
        };
        let name = &name;
        let Some(id) = self.lookup(name) else {
            if self.fn_types.contains_key(name) {
                self.err(span, "`own` is not needed: functions are copied automatically");
                return (self.check_expr(inner, expected, Ctx::Read), Vec::new());
            }
            self.missing_var(name, &nspan);
            return unknown();
        };
        let ty = self.vars[id].ty;
        let base = Ty::value(ty.base);
        if !self.check_not_moved(id, &nspan) {
            return (base, Vec::new());
        }
        if base.is_copy() && !base.is_unknown() {
            self.err(span, format!("`own` is not needed: `{base}` is copied automatically"))
                .help(format!("write just `{name}`"));
            return (base, Vec::new());
        }
        if self.vars[id].global == Some(GlobalKind::Const) {
            self.err(span, format!("`own` is not needed: `{name}` is a `const`, so every use is a new value"))
                .help(format!("write just `{name}`"));
            return (base, Vec::new());
        }
        if self.vars[id].global.is_some() {
            self.global_give_away(id, span);
            return (base, Vec::new());
        }
        if ty.is_ref() {
            let decl = self.vars[id].decl.clone();
            self.err(span, format!("cannot give away `{name}`: it is only borrowed"))
                .label(format!("`{name}` belongs to someone else"))
                .note(decl, "borrowed here")
                .help(format!("give away a copy: `own {name}.copy()`"));
            return (base, Vec::new());
        }
        self.access(id, Access::Move, span);
        self.states[id] = VarState::Moved(span.clone());
        self.moves.insert((nspan.start, nspan.end));
        (base, Vec::new())
    }

    /// `mut x` / `mut p.pos` – lends a place for changing.
    fn mut_ref(&mut self, place: &Place, span: &Span, ctx: Ctx) -> (Ty, Vec<Origin>) {
        let text = place_string(place);
        if ctx != Ctx::Bind {
            let (msg, help) = if ctx == Ctx::Read {
                ("`mut` lends a value for changing, but here it is only read", format!("write just `{text}`"))
            } else {
                (
                    "`mut` only lends the value, but here it must be owned",
                    format!("write `own {text}` to give it away, or `own {text}.copy()` for a copy"),
                )
            };
            self.err(span, msg).help(help);
            let Some(info) = self.resolve_place(place) else {
                return unknown();
            };
            return (info.ty, Vec::new());
        }
        let Some(info) = self.resolve_place_mut(place) else {
            return unknown();
        };
        if info.ty.is_unknown() {
            return unknown();
        }
        if info.ty.is_copy() && !self.mut_arg && !is_array_like(info.ty.base) {
            self.err(span, format!("`{text}` is `{}`, which is always copied; it cannot be borrowed with `mut`", info.ty))
                .label("a borrow of a copied value is written with `&`")
                .help(format!("write `{text}` without `mut` to get a copy, or `&mut {text}` to keep a borrow; to change it, write to it directly (`{}`) or pass `mut {text}` to a `mut {} x` parameter", direct_write(&text, info.ty.base), info.ty));
            // Go on as if it worked, so the error is not followed by others.
            let t = Ty {
                base: info.ty.base,
                reference: RefKind::Mut,
            };
            return (t, Vec::new());
        }
        self.unaligned(info.packed, info.ty.base, span, &format!("lend `{text}` for changing"));
        let root = info.root;
        let root_ty = self.vars[root].ty;
        if info.via_borrow && self.vars[root].param.is_some() && root_ty.is_ref() {
            // `mut this.map` with `&'a mut HashMap<K, V> map;`: what the parameter keeps.
            if !self.check_changeable(root, span, &format!("lend `{text}` for changing")) {
                return (Ty { base: info.ty.base, reference: RefKind::Mut }, Vec::new());
            }
            self.access_part(root, &info.part, Access::BorrowMut, span);
            let mut held = self.out_of_part(root, &info.part, self.contents(self.vars[root].param_bits & !CONTENTS_MASK, None));
            // The field waits until the new borrow ends.
            let waits = Origin::Local { target: root, part: info.part.clone(), mutable: true, span: span.clone(), reborrow: true, lt: None };
            return (Ty { base: info.ty.base, reference: RefKind::Mut }, {
                held.push(waits);
                held
            });
        }
        let origins = match root_ty.reference {
            _ if info.via_borrow && !root_ty.is_ref() => {
                if self.check_changeable(root, span, &format!("lend `{text}` for changing")) {
                    self.access_part(root, &info.part, Access::BorrowMut, span);
                    self.field_borrow(&info, true, span)
                } else {
                    Vec::new()
                }
            }
            RefKind::Mut => {
                // Lending again what was lent to us; `root` waits meanwhile.
                self.access_part(root, &info.part, Access::BorrowMut, span);
                let mut o = Self::with_mutability(self.origins_of(root), true);
                o.push(Origin::Local {
                    target: root,
                    part: info.part.clone(),
                    mutable: true,
                    span: span.clone(),
                    reborrow: true,
                    lt: None,
                });
                o
            }
            _ => {
                if !self.check_changeable(root, span, &format!("lend `{text}` for changing")) {
                    // Go on as if it worked, so the error is not followed by others.
                    let t = Ty {
                        base: info.ty.base,
                        reference: RefKind::Mut,
                    };
                    return (t, Vec::new());
                }
                self.access_part(root, &info.part, Access::BorrowMut, span);
                vec![Origin::Local {
                    target: root,
                    part: info.part.clone(),
                    mutable: true,
                    span: span.clone(),
                    reborrow: false,
                    lt: None,
                }]
            }
        };
        (
            Ty {
                base: info.ty.base,
                reference: RefKind::Mut,
            },
            origins,
        )
    }

    fn binary(
        &mut self,
        l: &Spanned<Expr>,
        op: BinOp,
        r: &Spanned<Expr>,
        span: &Span,
        expected: Option<Ty>,
    ) -> Type {
        if matches!(op, BinOp::And | BinOp::Or) {
            self.check_expr_expect(l, Ty::value(Type::Bool), Ctx::Read);
            self.check_expr_expect(r, Ty::value(Type::Bool), Ctx::Read);
            return Type::Bool;
        }

        let arith = matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor);
        let hint = if arith || matches!(op, BinOp::Shl | BinOp::Shr) { expected.map(|t| Ty::value(t.base)) } else { None };

        // `x << n`, `x >> n`: the type of `x`; `n` may be any integer type (like Rust).
        if matches!(op, BinOp::Shl | BinOp::Shr) {
            let lt = self.check_expr(l, hint, Ctx::Read);
            if let Some(t) = self.op_binary(lt, op, l, r, span) {
                return t;
            }
            let rt = self.check_expr(r, None, Ctx::Read);
            if lt.is_unknown() || rt.is_unknown() {
                return Type::Unknown;
            }
            if let Some(t) = self.op_builtin(lt.base, rt.base, op, l, r, span) {
                return t;
            }
            if !lt.base.is_int() || !rt.base.is_int() {
                self.err(span, format!("cannot apply `{}` to `{lt}` and `{rt}`", op.symbol()))
                    .help("a shift moves the bits of an integer by an integer number of places: `x << 3`");
                return Type::Unknown;
            }
            return lt.base;
        }

        // A literal takes its type from the other operand: `x + 1`, `1 + x`.
        let equals = matches!(op, BinOp::Eq | BinOp::Ne);
        let list = |e: &Spanned<Expr>| equals && matches!(e.0, Expr::Array(_) | Expr::ArrayRepeat { .. });
        let left_needs = (is_untyped_literal(&l.0) || self.needs_context(&l.0) || list(l) && !list(r)) && !self.needs_context(&r.0);
        // `list == [1, 2]`: the literal is an array of the elements it is compared with.
        let other = |c: &mut Self, t: Ty, lit: bool| match t.base {
            Type::Array(_) if lit => t.base.elem().map(|e| Ty::value(crate::types::intern_slice(e))),
            Type::Slice(_) => None,
            _ if lit => c.equals_slice(t.base).map(Ty::value),
            _ => None,
        }
        .unwrap_or(t);
        let (lt, rt) = if left_needs && !is_untyped_literal(&r.0) {
            let rt = self.check_expr(r, hint, Ctx::Read);
            let want = other(self, rt, list(l));
            let lt = self.check_expr(l, Some(want), Ctx::Read);
            (lt, rt)
        } else {
            let lt = self.check_expr(l, hint, Ctx::Read);
            if let Some(t) = self.op_binary(lt, op, l, r, span) {
                return t;
            }
            let want = other(self, lt, list(r));
            let rt = self.check_expr(r, Some(want), Ctx::Read);
            (lt, rt)
        };
        let result = |t: Type| if arith { t } else { Type::Bool };

        if lt.is_unknown() || rt.is_unknown() {
            return result(Type::Unknown);
        }
        if let Some(t) = self.op_builtin(lt.base, rt.base, op, l, r, span) {
            return t;
        }
        // `&x == p`: the borrow is used as a pointer.
        let (mut lt, mut rt) = (lt, rt);
        let (lb, rb) = (lt.base, rt.base);
        for (t, other) in [(&mut lt, rb), (&mut rt, lb)] {
            if let (Some((e, m)), true) = (t.base.amp(), other.ptr().is_some()) {
                t.base = intern_ptr(e, m);
            }
        }
        let compares = matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge);
        if let (true, Some((a, _)), Some((b, _))) = (compares, lt.base.amp(), rt.base.amp()) {
            // `r == s`: the values behind them, like Rust.
            if a == b {
                let (l, r) = (self.open_ref(l, 1), self.open_ref(r, 1));
                return self.binary(&l, op, &r, span, expected);
            }
        }
        if let Some((t, e)) = [(lt, l), (rt, r)].into_iter().find(|(t, _)| t.base.amp().is_some()) {
            let text = expr_text(&e.0).unwrap_or_else(|| "r".to_string());
            self.err(span, format!("cannot apply `{}` to a borrow `{t}`", op.symbol()))
                .label("the borrow itself is not a value to compute with")
                .help(format!("read the value it borrows with `*`: `*{text}`"));
            return result(Type::Unknown);
        }
        // Pointers: `p + n`, `p - n` move by n elements; `p == q` compares addresses.
        if lt.base.ptr().is_some() || rt.base.ptr().is_some() {
            let (lp, rp) = (lt.base.ptr(), rt.base.ptr());
            match op {
                BinOp::Add | BinOp::Sub if lp.is_some() && rt.base.is_int() => return lt.base,
                BinOp::Add if rp.is_some() && lt.base.is_int() => {
                    self.err(span, "write the pointer first: `p + n`").help("`p + n` points n elements further");
                    return rt.base;
                }
                BinOp::Sub if lp.is_some() && rp.is_some() => {
                    self.err(span, "subtracting two pointers is not supported (yet)")
                        .help("count the elements with an index instead");
                    return Type::Unknown;
                }
                BinOp::Eq | BinOp::Ne if lp.is_some() && rp.is_some() && lp.unwrap().0 == rp.unwrap().0 => return Type::Bool,
                BinOp::Add | BinOp::Sub if lp.is_some() => {
                    self.err(span, format!("cannot apply `{}` to `{lt}` and `{rt}`", op.symbol()))
                        .help("a pointer moves by a whole number of elements: `p + 1`, `p - 2` (any integer type)");
                    return lt.base;
                }
                _ => {
                    let e = self.err(span, format!("cannot apply `{}` to `{lt}` and `{rt}`", op.symbol()));
                    if lp.is_some() && rp.is_some() {
                        e.help("pointers can be compared only with `==` / `!=`, and only when they point to the same type");
                    } else {
                        e.help("with pointers only `p + n`, `p - n`, `p == q` and `p != q` work; read the value with `*p` (inside `unsafe`)");
                    }
                    return result(Type::Unknown);
                }
            }
        }
        // Text: `a + b` makes a new `String` (on the heap); `==` compares the text.
        if self.is_text(lt.base) && self.is_text(rt.base) && matches!(op, BinOp::Add | BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge) {
            if op == BinOp::Add {
                return self.heap_string(span, "`+` on text");
            }
            if lt.base != rt.base || lt.base != Type::Str {
                return Type::Bool;
            }
        }
        // `list == slice`: `impl Equatable<T[]> for List<T>`; an array is lent as a slice.
        if equals && lt.base != rt.base {
            let lent = |t: Type| match t {
                Type::Array(_) => vec![t, crate::types::intern_slice(t.elem().unwrap())],
                _ => vec![t],
            };
            let (ls, rs) = (lent(lt.base), lent(rt.base));
            // A slice and an array: element by element, as two slices.
            if matches!((lt.base, rt.base), (Type::Slice(_), Type::Array(_)) | (Type::Array(_), Type::Slice(_))) && ls.last() == rs.last() && comparable(*ls.last().unwrap()) {
                return Type::Bool;
            }
            for a in &ls {
                for b in &rs {
                    if a == b {
                        continue;
                    }
                    if let Some(name) = self.equals_of(*a, *b, span) {
                        let at = if op == BinOp::Ne { l.1.end..r.1.start } else { span.clone() };
                        self.note_equals(*a, &name, r, span, &at);
                        self.op_uses.insert((span.start, span.end), op_traits::OpUse::Equals(name, op == BinOp::Ne));
                        return Type::Bool;
                    }
                }
            }
        }
        if lt != rt {
            self.note_lit(l, rt.base);
            self.note_lit(r, lt.base);
            let help = if lt.base.is_numeric() && rt.base.is_numeric() {
                format!(
                    "both sides must have the same type; Flint has no implicit conversions – convert one side with a cast, e.g. `({lt})` or `({rt})` in front of it"
                )
            } else if let (true, Type::Struct(_) | Type::Enum(_)) = (equals, lt.base) {
                format!("both sides must have the same type, or the left one needs `impl Equatable<{0}> for {1} {{ bool fn equals(this, {0} other) {{ ... }} }}`", rt.base, lt.base)
            } else {
                "both sides must have the same type; Flint has no implicit conversions".to_string()
            };
            self.err(span, format!("cannot apply `{}` to `{lt}` and `{rt}`", op.symbol()))
                .help(help);
            return result(lt.base);
        }

        let t = lt.base;
        let allowed = match op {
            BinOp::Add => t.is_numeric() || t == Type::Str,
            BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => t.is_numeric(),
            BinOp::Eq | BinOp::Ne => comparable(t),
            BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge => crate::types::implements(t, "std::core::Comparable"),
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => t.is_int() || t == Type::Bool,
            BinOp::And | BinOp::Or | BinOp::Shl | BinOp::Shr => unreachable!(),
        };
        if !allowed {
            let header = |tr: &str| self.impl_header_example_t(t, tr);
            let (eq_header, cmp_header) = (header("std::core::Equatable"), header("std::core::Comparable"));
            let e = self.err(span, format!("operator `{}` cannot be used with `{t}`", op.symbol()));
            let trait_name = match op {
                BinOp::Eq | BinOp::Ne => Some(("std::core::Equatable", "bool fn equals(this, {t} other)")),
                BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge => Some(("std::core::Comparable", "i32 fn compare(this, {t} other)")),
                _ => None,
            };
            match (t, trait_name) {
                (Type::Param(_), Some((tr, _))) => {
                    e.help(format!("`{}` needs the trait `{tr}`: add `where {t} : {tr}`", op.symbol()));
                }
                (Type::Struct(_) | Type::Enum(_), Some((tr, m))) => {
                    let h = if tr == "std::core::Equatable" { &eq_header } else { &cmp_header };
                    let other = h.rsplit(" for ").next().unwrap_or("").to_string();
                    e.help(format!("`{}` needs the trait `{tr}`: add `{h} {{ {} {{ ... }} }}`", op.symbol(), m.replace("{t}", &other)));
                }
                (Type::Param(_), None) => {
                    e.help(format!("`{t}` can be any type; operators on type parameters are not supported yet, even with `where {t} : Add<{t}>`; operators work on numbers and on structs and enums with the trait (`{}`)", op.symbol()));
                }
                _ => {}
            }
        }
        result(t)
    }


    fn struct_lit(
        &mut self,
        name: &Spanned<String>,
        targs: &[Spanned<TypeExpr>],
        fields: &[(Spanned<String>, Spanned<Expr>)],
        span: &Span,
        expected: Option<Ty>,
    ) -> (Ty, Vec<Origin>) {
        let found = if self.generic_structs.contains_key(&name.0) {
            match self.generic_struct_lit_type(name, targs, fields, span, expected) {
                Some(sid) => Some(sid),
                None => {
                    for (_, v) in fields {
                        self.check_expr(v, None, Ctx::Read);
                        self.take_origins();
                    }
                    return unknown();
                }
            }
        } else {
            if let Some(a) = targs.first() {
                self.err(&a.1, format!("`{}` has no type parameters", name.0))
                    .help(format!("write just `{} {{ ... }}`", name.0));
            }
            self.struct_ids.get(&name.0).copied()
        };
        let Some(sid) = found else {
            self.err(&name.1, format!("cannot find struct `{}`", name.0));
            for (_, v) in fields {
                self.check_expr(v, None, Ctx::Read);
            }
            return unknown();
        };
        self.record_struct_targs(sid, span);
        let is_union = crate::types::is_union(sid);
        let base = self.base_struct_name(sid);
        let owner = self.vis.item_module.get(&base).cloned().unwrap_or_default();
        if !self.vis.same_module(name.1.start, &owner) {
            let hidden: Vec<String> = self.structs[&sid]
                .fields
                .iter()
                .filter(|(n, _)| self.vis.private_fields.contains(&(base.clone(), n.clone())))
                .filter(|(n, _)| !is_union || fields.iter().any(|(f, _)| f.0 == *n))
                .map(|(n, _)| format!("`{n}`"))
                .collect();
            if !hidden.is_empty() {
                let file = self.vis.file_of(&owner);
                let short = base.rsplit("::").next().unwrap_or(&base).to_string();
                self.err(&name.1, format!("`{base}` cannot be created here: field {} is private", hidden.join(", ")))
                    .label(format!("private fields can only be set in `{file}`"))
                    .help(format!("create it with a `pub` function of `{short}` in `{file}`, or mark the fields `pub` there"));
            }
        }
        let mut seen = HashSet::default();
        let mut kept = Vec::new();
        for (fname, value) in fields {
            if !seen.insert(fname.0.clone()) {
                self.err(&fname.1, format!("field `{}` is set twice", fname.0));
            }
            match self.field_or_err(sid, fname) {
                Some(Ty { base: Type::Borrow(b), .. }) => {
                    // `View { p = pl }`: the field keeps a borrow of `pl`.
                    let o = self.kept_borrow(value, b, Some(&fname.0));
                    kept.extend(o);
                    continue;
                }
                Some(ft) => {
                    self.check_expr_expect(value, ft, Ctx::Own);
                }
                None => {
                    self.check_expr(value, None, Ctx::Read);
                }
            }
            self.take_origins();
        }
        let missing: Vec<String> = self.structs[&sid]
            .fields
            .iter()
            .filter(|(n, _)| !seen.contains(n))
            .map(|(n, _)| format!("`{n}`"))
            .collect();
        if is_union {
            if fields.len() != 1 {
                let shown = self.structs[&sid].name.clone();
                let first = self.structs[&sid].fields.first().map(|f| f.0.clone()).unwrap_or_default();
                self.err(span, format!("a value of the union `{shown}` sets exactly one field"))
                    .label(format!("{} fields are set here", fields.len()))
                    .help(format!("all fields share one place; write one of them, e.g. `{} {{ {} = ... }}`", name.0, first));
            }
        } else if !missing.is_empty() {
            let shown = self.structs[&sid].name.clone();
            self.err(span, format!("missing field(s) {} in `{shown}`", missing.join(", ")))
                .help("every field must be set; Flint has no default values");
        }
        (Ty::value(Type::Struct(sid)), kept)
    }


    fn ternary(
        &mut self,
        c: &Spanned<Expr>,
        a: &Spanned<Expr>,
        b: &Spanned<Expr>,
        expected: Option<Ty>,
        ctx: Ctx,
    ) -> (Ty, Vec<Origin>) {
        self.check_expr_expect(c, Ty::value(Type::Bool), Ctx::Read);
        let before = self.snapshot();

        // Only one branch runs; check each from the same starting state.
        // A literal branch takes its type from the other branch: `c ? 1 : x`.
        let literal_first = is_untyped_literal(&a.0) && !is_untyped_literal(&b.0);
        let (first, second) = if literal_first { (b, a) } else { (a, b) };
        let t1 = self.check_expr(first, expected, ctx);
        let o1 = self.take_origins();
        let after_first = self.snapshot();
        self.restore(&before);
        let hint = if t1.is_unknown() { expected } else { Some(t1) };
        let t2 = self.check_expr(second, hint, ctx);
        let o2 = self.take_origins();
        self.merge_with(&after_first);

        if t1.base != t2.base && !t1.is_unknown() && !t2.is_unknown() {
            let (ta, tb) = if literal_first { (t2, t1) } else { (t1, t2) };
            self.err(&b.1, "both branches of `? :` must have the same type")
                .label(format!("this is `{tb}`, the other branch is `{ta}`"));
        } else if t1.reference != t2.reference && !t1.is_unknown() && !t2.is_unknown() {
            self.err(&b.1, "one branch of `? :` borrows a variable and the other makes a new value")
                .help("use `own x.copy()` on the borrowed branch so both give a new value");
        }
        let t = if t1.is_unknown() { t2 } else { t1 };
        let mut origins = o1;
        origins.extend(o2);
        (t, origins)
    }

    /// `match (value) { A => x, B => { ...; y } }` where a value is needed.
    fn match_expr(&mut self, value: &Spanned<Expr>, arms: &[MatchArm], span: &Span, expected: Option<Ty>, ctx: Ctx) -> (Ty, Vec<Origin>) {
        let key = (span.start, span.end);
        let strict = self.match_strict.take() == Some(key) && expected.is_some_and(|t| !t.is_unknown());
        let ret = self.match_ret.take().filter(|r| r.0 == key).map(|r| r.1);
        let own = self.own_lit_site == Some(key);
        self.own_lit_site = None;
        let optional = ctx == Ctx::Read || self.marker_optional == Some(key);
        let (mut_arg, ret_mut) = (std::mem::take(&mut self.mut_arg), std::mem::take(&mut self.ret_mut));
        self.str_arg = false;

        // A hidden variable holds what the values borrow: so a value that borrows
        // something that ends with its arm is found like any other variable.
        let holder = self.vars.len();
        self.vars.push(Var {
            name: "the value of `match`".to_string(),
            ty: Ty::unknown(),
            mutable: false,
            decl: span.clone(),
            param: None,
            from_param: false,
            param_bits: 0,
            param_marks: Vec::new(),
            for_init: false,
            loop_var: false,
            global: None,
            deferred: false,
            lit: false,
        });
        self.states.push(VarState::Ok);
        let start = Yield {
            key,
            expected,
            strict,
            ctx: if ctx == Ctx::Read { Ctx::Bind } else { ctx },
            optional,
            own,
            ret,
            mut_arg,
            ret_mut,
            holder,
            got: Vec::new(),
            silent: Vec::new(),
            tail: (0, 0),
        };

        let before = self.snapshot();
        let (errors, loops, uses) = (self.errors.len(), self.loops.clone(), self.one_access.clone());
        let noted = self.mark_notes();
        self.yields.push(start.clone());
        let mut left = self.match_stmt(value, arms, span);
        let mut y = self.yields.pop().unwrap();
        let mut again = None;
        if expected.is_none_or(|t| t.is_unknown()) {
            // `A => 1, B => n`, `A => None, B => Some(n)`: such a value takes its type
            // from the arm that knows it.
            let known = y.got.iter().find(|(t, _, lit)| !lit && !t.is_unknown()).map(|g| g.0);
            again = known.filter(|k| y.got.iter().any(|(t, _, lit)| t.is_unknown() || *lit && t.base != k.base));
        }
        match again {
            Some(t) => {
                self.restore(&before);
                self.errors.truncate(errors);
                (self.loops, self.one_access) = (loops, uses);
                self.undo_notes(noted);
                self.vars[holder].from_param = false;
                self.vars[holder].param_bits = 0;
                self.vars[holder].param_marks.clear();
                self.yields.push(Yield { expected: Some(Ty::value(t.base)), ..start });
                left = self.match_stmt(value, arms, span);
                y = self.yields.pop().unwrap();
            }
            None => self.keep_notes(noted),
        }
        self.mut_arg = mut_arg;

        for (at, thrown) in &y.silent {
            if let Some(e) = thrown {
                self.err(e, "the `;` after this value throws it away, but the value of the `match` is used")
                    .label("the value of this arm?")
                    .help("the value of a block is its last line without `;`: remove the `;`");
                continue;
            }
            self.err(at, "this arm gives no value, but the value of the `match` is used")
                .help("end the block with the value, without `;` (`{ ...; value }`), or leave with `return`, `break`, `continue` or `panic(...)`");
        }
        // (`match (e) { }` on an enum without variants never gives anything)
        let left = left || arms.is_empty();
        self.match_left = left.then_some(key);
        if left && self.yields.last().is_none_or(|o| o.tail != key) {
            self.err(span, "no arm of this `match` gives a value")
                .label("every arm leaves")
                .help("write the `match` as a statement of its own");
        }
        let origins = self.origins_of(holder);
        self.loans.retain(|l| l.holder != Some(holder));

        let mut known: Vec<&(Ty, Span, bool)> = y.got.iter().filter(|g| !g.0.is_unknown()).collect();
        if known.iter().any(|g| g.0.base != Type::Void) {
            for (_, at, _) in known.iter().filter(|g| g.0.base == Type::Void) {
                self.err(at, "this gives no value, but the value of the `match` is used")
                    .label("this is `void`")
                    .help("the arm has to end with a value (`{ ...; value }`), or leave with `return`, `break`, `continue` or `panic(...)`");
            }
            known.retain(|g| g.0.base != Type::Void);
        }
        let Some((first, first_at, _)) = known.first().copied().cloned() else {
            self.lent_matches.remove(&key);
            return unknown();
        };
        let mut t = first;
        // Text and slices are borrows by themselves: nothing more is lent.
        let view = matches!(t.base, Type::Str | Type::Slice(_));
        for (o, at, _) in &known[1..] {
            if o.base != first.base {
                if !self.errors.iter().any(|d| d.span == *at) {
                    self.err(at, "every arm of `match` must give the same type").label(format!("this is `{o}`, the first arm gives `{first}`"));
                }
            } else if (o.reference == RefKind::None) != (first.reference == RefKind::None) && !view {
                // (a value that ends with its arm is reported already)
                if self.errors.iter().any(|d| d.span == *at || d.span == first_at) {
                    continue;
                }
                self.err(at, "one arm of `match` borrows a variable and another one makes a new value")
                    .label(if o.is_ref() { "this is borrowed" } else { "this is a new value" })
                    .help("use `own x.copy()` where a variable is borrowed (or `own x` to give it away), so every arm gives a new value");
            } else {
                t.reference = match (t.reference, o.reference) {
                    (RefKind::None, r) | (r, RefKind::None) => r,
                    (a, b) => merge_kind(a, b),
                };
            }
        }
        if t.is_ref() && !view {
            self.lent_matches.insert(key);
        } else {
            self.lent_matches.remove(&key);
        }
        match crate::types::type_expr_in_generics(t.base, span) {
            Some(te) => self.match_types.insert(key, te.0),
            None => self.match_types.remove(&key),
        };
        if carries_borrow(t.base) {
            self.call_carried.insert(key, origins.clone());
        } else {
            self.call_carried.remove(&key);
        }
        (t, origins)
    }

    /// The value of an arm (`Stmt::Value`). Returns `true` when it leaves instead.
    fn arm_value(&mut self, v: &Spanned<Expr>, span: &Span) -> bool {
        let Some(y) = self.yields.last().cloned() else { return false };
        if matches!(&v.0, Expr::Call(callee, _) if matches!(&callee.0, Expr::Var(n) if n == "panic" && self.lookup(n).is_none())) {
            return self.check_stmt_inner(&Stmt::Expr(v.clone()), span);
        }
        let key = (v.1.start, v.1.end);
        self.yields.last_mut().unwrap().tail = key;
        if y.optional {
            self.marker_optional = Some(key);
        }
        if y.own {
            self.own_site(v);
        }
        if let Some(ret) = y.ret {
            if ret.base != Type::Void && !ret.is_unknown() {
                self.return_marker(v, ret);
            }
            self.match_ret = Some((key, ret));
        }
        (self.mut_arg, self.ret_mut) = (y.mut_arg, y.ret_mut);
        self.match_left = None;
        let mut t = match y.expected {
            Some(want) if y.strict => {
                let t = self.check_expr_expect(v, want, y.ctx);
                if t.is_unknown() { t } else { Ty { base: want.base, reference: t.reference } }
            }
            want => self.check_expr(v, want, y.ctx),
        };
        (self.mut_arg, self.ret_mut) = (false, false);
        let mut origins = self.take_origins();
        if self.match_left.take() == Some(key) {
            return true;
        }
        if y.own {
            self.literal_own_check(v, "{}");
        }
        if y.strict && y.expected.is_some_and(|w| w.base == Type::Void) {
            t = Ty::unknown();
        }
        if carries_borrow(t.base) {
            origins.extend(self.carried(v));
        }
        self.hold(y.holder, origins);
        let lit = is_untyped_literal(&v.0);
        self.yields.last_mut().unwrap().got.push((t, v.1.clone(), lit));
        false
    }

    /// After the body of an arm of a `match` with a value: whether it gave one that is
    /// still there.
    fn arm_done(&mut self, arm: &MatchArm, span: &Span, left: bool) {
        let Some(y) = self.yields.last().filter(|y| y.key == (span.start, span.end)) else { return };
        let (holder, value) = (y.holder, y.got.last().map(|g| g.1.clone()));
        let gives = matches!(arm.body.last(), Some((Stmt::Value(_), _)));
        if !left && !gives {
            let at = arm.pats[0].name.1.clone();
            let thrown = match arm.body.last() {
                Some((Stmt::Expr(e), _)) => self.expr_types.of(e).filter(|t| t.base != Type::Void).map(|_| e.1.clone()),
                _ => None,
            };
            self.yields.last_mut().unwrap().silent.push((at, thrown));
        }
        if let (VarState::Dangling(name, decl), Some(at)) = (self.states[holder].clone(), value) {
            let copied = self.vars.iter().any(|v| v.decl == decl && v.ty.is_copy());
            let help = if copied { format!("give the value itself (`{name}`)") } else { format!("give the value itself away: `own {name}` (or `own {name}.copy()`)") };
            self.err(&at, format!("the value of this arm borrows `{name}`, which ends with the arm"))
                .note(decl, format!("`{name}` is declared here"))
                .help(format!("{help}, or declare it before the `match`"));
        }
        self.states[holder] = VarState::Ok;
    }

    fn field_access(
        &mut self,
        whole: &Spanned<Expr>,
        base: &Spanned<Expr>,
        field: &Spanned<String>,
        ctx: Ctx,
    ) -> (Ty, Vec<Origin>) {
        if let Some((vspan, path)) = field_chain(&whole.0) {
            self.part_hint.entry((vspan.start, vspan.end)).or_insert(path);
        }
        let part = self.enter_part(whole);
        let bt = self.check_expr(base, None, Ctx::Read);
        self.leave_part(part);
        self.take_origins();
        if let Some(n) = Self::ref_depth(bt.base) {
            // `r.x` through a borrow: `(*r).x`.
            let open = self.open_ref(base, n);
            return self.field_access(&(Expr::Field { base: Box::new(open.clone()), field: field.clone() }, whole.1.clone()), &open, field, ctx);
        }
        if field.0 == "length" && (is_array_like(bt.base) || self.view_elem(bt.base).is_some() || self.is_text(bt.base)) && !self.has_field(bt.base, "length") {
            let e = self.err(&field.1, "`.length` is now called `.len`");
            if is_array_like(bt.base) {
                e.help(format!("write `{}.len`", expr_text(&base.0).unwrap_or("a".to_string())));
            } else {
                e.help(format!("write `{}.len()`", expr_text(&base.0).unwrap_or("x".to_string())));
            }
            return plain(Type::Usize);
        }
        // (`list.len` on a type with its own method `len()` is a forgotten `()`.)
        if field.0 == "len" && matches!(bt.base, Type::Struct(_)) && !self.usable_member(bt.base, field) && self.method_at(bt.base, "len").is_none() {
            // `b.len` on a wrapper of an array: the length of the array inside.
            let mut t = bt.base;
            while let Some(n) = self.deref_target(t) {
                self.view_elem(n);
                t = n;
                if is_array_like(n) || self.cached_view(n).is_some() {
                    break;
                }
            }
            if self.deref_to(bt.base, &field.1, |_, t| is_array_like(t)).is_some() {
                self.builtins.insert((whole.1.start, whole.1.end));
                return plain(Type::Usize);
            }
        }
        if is_array_like(bt.base) && field.0 == "len" {
            self.builtins.insert((whole.1.start, whole.1.end));
            return plain(Type::Usize);
        }
        let Some(ft) = self.member_or_err(bt, field) else {
            return unknown();
        };
        if ctx == Ctx::Read || (ft.is_copy() && !self.forced_borrow(&whole.1)) {
            return (ft, Vec::new());
        }
        if ft.base.amp().is_some() {
            let want = self.wanted_ref(&whole.1);
            return self.take_ref(whole, ft.base, want);
        }
        // `this.map.entries[i].k` with a borrow `map` on the way: `(*this.map).entries[i].k`.
        if let Some(open) = self.open_expr(whole) {
            let Expr::Field { base, .. } = &open.0 else { unreachable!() };
            return self.field_access(&open, base, field, ctx);
        }
        let text = place_text(&whole.0);
        match (ctx, self.expr_place(&whole.0)) {
            (Ctx::Bind, Some(info)) => self.bind_place(&info, &whole.1),
            _ if is_deref_place(&whole.0) => {
                if ctx == Ctx::Bind && self.behind_ref(&whole.0) {
                    return self.ref_borrow(whole, ft, false, &whole.1);
                }
                if ctx == Ctx::Bind {
                    if let Some(r) = self.unsafe_ptr_borrow(&whole.0, ft, false, &whole.1) {
                        return r;
                    }
                }
                self.deref_keep_err(&whole.1, ft);
                (ft, Vec::new())
            }
            (Ctx::Bind, None) => {
                self.err(&whole.1, "cannot borrow a field of a temporary value")
                    .help("store the value in a variable first");
                unknown()
            }
            (Ctx::Return, Some(_)) if !ft.is_ref() && !ft.is_unknown() => {
                // `return this.value;` gives the field away like `own this.value`:
                // the signature already says `own`.
                self.move_field(whole, &whole.1, true);
                (ft, Vec::new())
            }
            _ => {
                let help = match text {
                    Some(t) => format!("write `own {t}` to give the field away, or `own {t}.copy()` to keep it"),
                    None => "use `.copy()` to keep the value".to_string(),
                };
                self.err(&field.1, format!("cannot give away field `{}` (type `{ft}`) of a struct", field.0))
                    .help(help);
                (ft, Vec::new())
            }
        }
    }

    fn path(&mut self, ty: &Spanned<String>, targs: &[Spanned<TypeExpr>], name: &Spanned<String>) -> (Ty, Vec<Origin>) {
        if self.generic_structs.contains_key(&ty.0) {
            self.err(&name.1, format!("`{}::{}` of the generic struct `{}` can only be called", ty.0, name.0, ty.0))
                .help(format!("call it: `{}::{}(...)`", ty.0, name.0));
            return unknown();
        }
        if let Some(a) = targs.first() {
            self.err(&a.1, format!("`{}` has no type parameters", ty.0))
                .help(format!("write `{}::{}`", ty.0, name.0));
        }
        let Some(sid) = self.path_owner(&ty.0) else {
            if self.traits.contains_key(&ty.0) {
                let shown = ty.0.rsplit("::").next().unwrap_or(&ty.0).to_string();
                self.err(&ty.1, format!("`{shown}` is a trait: it is not clear whose `{}` is meant", name.0))
                    .help(format!("call a method on a value: `(value as {shown}).{0}(...)`, or a function on a type: `(MyType as {shown})::{0}(...)`", name.0));
                return unknown();
            }
            self.err(&ty.1, format!("cannot find struct `{}`", ty.0));
            return unknown();
        };
        self.check_method_vis(&ty.0, name);
        match self.methods.get(&(sid, name.0.clone())).map(|m| m.receiver) {
            None => {
                let what = if self.in_callee { "function" } else { "constant or function" };
                self.err(&name.1, format!("`{}` has no {what} `{}`", ty.0, name.0));
                unknown()
            }
            Some(Some(_)) => {
                self.err(&name.1, format!("`{}` takes `this`; call it on a value", name.0))
                    .help(format!("e.g. `value.{}(...)`", name.0));
                unknown()
            }
            Some(None) => {
                let key = format!("{}::{}", ty.0, name.0);
                if self.unsafe_value(&key, &name.1) {
                    return unknown();
                }
                (self.fn_types.get(&key).copied().unwrap_or(Ty::unknown()), Vec::new())
            }
        }
    }

    /// The key of the methods of the type named in `Type::f` (a struct, or a built-in
    /// type with functions from an `impl`: `string::format`).
    fn path_owner(&self, name: &str) -> Option<usize> {
        match self.struct_ids.get(name) {
            Some(&sid) => Some(sid),
            None => Type::from_name(name).and_then(crate::types::type_key),
        }
    }

    fn check_args_read(&mut self, args: &[Spanned<Expr>]) {
        for a in args {
            let a = strip_marker(a);
            self.check_expr(&a, None, Ctx::Read);
        }
        self.take_origins();
    }

    /// `String` of `std::heap`: the type of new text (`toString()`,
    /// `string::format`, `a + b`). Without the heap it is an error.
    fn heap_string(&mut self, span: &Span, what: &str) -> Type {
        if let Some(ctx) = self.const_ctx {
            self.err(span, format!("{what} makes new text on the heap, which cannot be done in {ctx}"))
                .label("there is no heap while compiling")
                .help("make the text while the program runs, e.g. in `main`; a `const` or `static` can hold a literal: `const string NAME = \"...\";`");
        }
        if let Some(&id) = self.struct_ids.get("std::heap::String") {
            return Type::Struct(id);
        }
        let off = crate::modules::NO_HEAP.load(std::sync::atomic::Ordering::Relaxed);
        let e = self.err(span, format!("{what} makes new text, a `String` on the heap, but the heap is {}", if off { "turned off (`--no-heap`)" } else { "not available" }));
        e.help("print values directly (`println(\"{0} and {1}\", a, b)`), or put text into a fixed-capacity `String<N>` of `std::heapless` with `append`");
        Type::Unknown
    }

    /// Whether a type is text: `string`, or `String` of `std::heap` / `std::heapless`.
    fn is_text(&self, t: Type) -> bool {
        match t {
            Type::Str => true,
            Type::Struct(sid) => {
                let n = self.base_struct_name(sid);
                n == "std::heap::String" || n == "std::heapless::String"
            }
            _ => false,
        }
    }

    /// What to do so that a type without `Clone` can be copied.
    pub(super) fn clone_help(&self, t: Type) -> String {
        match crate::types::not_cloneable(t) {
            Some(p @ Type::Param(_)) => format!("`{p}` may be any type; ask for one that can be copied: `where {p} : Clone`"),
            Some(p) if crate::types::has_impl(p, "std::core::Drop") => {
                format!("`{p}` has `Drop`, so two copies would clean up the same thing twice; say how to copy it with `{} {{ own {p} fn copy(this) {{ ... }} }}`, or give the value away with `own`", self.impl_header_example_t(p, "std::core::Clone"))
            }
            Some(p) => format!("a `{p}` cannot be copied; give the value away with `own`, or lend it"),
            None => String::new(),
        }
    }

    /// `x.copy()` – an owned copy of any value with `Clone`.
    fn builtin_copy(&mut self, recv: &Spanned<Expr>, args: &[Spanned<Expr>], span: &Span) -> (Ty, Vec<Origin>) {
        let t = self.check_expr(recv, None, Ctx::Read);
        self.take_origins();
        if let Some(n) = Self::ref_depth(t.base) {
            let open = self.open_ref(recv, n);
            return self.builtin_copy(&open, args, span);
        }
        if t.base == Type::Str {
            self.err(span, "a `string` is borrowed text and cannot be copied")
                .help("make your own text on the heap: `own String::from(s)`");
            return unknown();
        }
        if !args.is_empty() {
            self.err(span, format!("`copy` takes no arguments, but {} were given", args.len()));
            self.check_args_read(args);
        }
        if t.base == Type::Void {
            self.err(&recv.1, "cannot copy a `void` value");
            return unknown();
        }
        if !crate::types::has_impl(t.base, "std::core::Clone") && self.has_interior_mut(t.base) {
            self.err(span, format!("a `{}` cannot be copied", t.base))
                .label("there must be only one of it")
                .help("a value with `InnerMut` (like `Atomic`, `Mutex`, `OnceLock`) is shared by borrowing it, not by copying (use it from a `static`, or lend it to functions)");
            return unknown();
        }
        if let Type::Slice(_) = t.base {
            self.err(&recv.1, format!("cannot copy a slice `{}`: its length is not known when compiling", t.base))
                .help("copy single elements, or copy the whole array it comes from");
            return unknown();
        }
        if keeps_mut_borrow(t.base) {
            self.err(span, format!("a `{}` cannot be copied: it keeps a borrow for changing", t.base))
                .label("a borrow for changing must stay the only one")
                .help("give it away with `own`, or lend it with `mut`");
            return unknown();
        }
        if let Some(part) = crate::types::not_cloneable(t.base) {
            let help = self.clone_help(t.base);
            let e = self.err(span, format!("a `{}` cannot be copied: it does not have the trait `Clone`", t.base));
            if part != t.base {
                e.label(format!("it contains a `{part}`"));
            }
            e.help(help);
            return unknown();
        }
        // A copy keeps the same borrows (`&'a Player p;`, text).
        let kept = if carries_borrow(t.base) { self.carried(recv) } else { Vec::new() };
        (Ty::value(t.base), kept)
    }

    /// The methods named `name` that `t` has from several traits: with the trait
    /// of each (empty where the name is one method, or the type's own method has it).
    fn same_methods(&mut self, t: Type, name: &str) -> Vec<(String, String)> {
        let Some(all) = self.same_names.get(name).cloned() else { return Vec::new() };
        let mut out: Vec<(String, String)> = Vec::new();
        if let Type::Param(p) = t {
            for b in crate::types::param_bounds(p) {
                let methods = self.traits.get(&b).map(|t| t.methods.iter().map(|m| m.0.clone()).collect::<Vec<_>>()).unwrap_or_default();
                let b = b.trim_end_matches(crate::types::TRAIT_MARK).to_string();
                out.extend(methods.into_iter().filter(|m| m == name || all.iter().any(|(n, _)| n == m)).map(|m| (m, b.clone())));
            }
            if !out.is_empty() {
                // What its bounds say goes before traits that every type has (`impl<T> Look for T`), as in Rust.
                out.sort();
                out.dedup();
                return out;
            }
        } else if let Some(k) = self.method_key(t, name) {
            let of = self.method_impl.get(&(k, name.to_string())).and_then(|&i| self.impl_traits.get(i).cloned().flatten());
            // A method of the type itself goes before those of traits, as in Rust.
            let Some(tr) = of else { return Vec::new() };
            out.push((name.to_string(), tr));
        }
        for (n, tr) in all {
            if self.method_at(t, &n).is_some() || !self.method_variants(t, &n).is_empty() {
                out.push((n, tr));
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// Which of the methods of one name from several traits a call means (see
    /// same_names.rs): its name in the program, recorded for the rewriting.
    /// `None`: there is nothing to choose.
    fn pick_same(&mut self, t: Type, method: &Spanned<String>, through: bool) -> Option<Spanned<String>> {
        if !self.same_names.contains_key(&method.0) || self.chosen_trait.contains_key(&(method.1.start, method.1.end)) {
            return None;
        }
        let mut cur = t;
        let mut found = self.same_methods(cur, &method.0);
        // `b.fly()` on a `Box<Human>`.
        for _ in 0..deref_check::MAX_DEREFS {
            if !through || !found.is_empty() || self.method_at(cur, &method.0).is_some() || !matches!(cur, Type::Struct(_) | Type::Array(_)) {
                break;
            }
            let Some(next) = self.method_step(cur) else { break };
            cur = next;
            found = self.same_methods(cur, &method.0);
        }
        let first = found.first()?.0.clone();
        if found.len() > 1 {
            let short = |t: &str| t.rsplit("::").next().unwrap_or(t).to_string();
            let traits: Vec<String> = found.iter().map(|(_, t)| format!("`{t}`")).collect();
            let help = if through {
                format!("say which one is meant: `(value as {}).{}(...)`", short(&found[0].1), method.0)
            } else {
                format!("say which one is meant: `({cur} as {})::{}(...)`", short(&found[0].1), method.0)
            };
            self.err(&method.1, format!("`{cur}` has a method `{}` from several traits: {}", method.0, traits.join(", ")))
                .label("it is not clear which one is meant")
                .help(help);
        }
        if first == method.0 {
            return None;
        }
        if self.op_sugar {
            self.op_uses.insert((method.1.start, method.1.end), OpUse::Rename(first.clone()));
        }
        Some((first, method.1.clone()))
    }

    /// `(h as Pilot).fly()`: the method of the trait `Pilot`, whatever other methods of
    /// that name the value has (Rust's `Pilot::fly(&h)`).
    #[allow(clippy::too_many_arguments)]
    fn trait_method_call(&mut self, of: &Chosen, recv: &Spanned<Expr>, method: &Spanned<String>, targs: &[Spanned<TypeExpr>], args: &[Spanned<Expr>], span: &Span, expected: Option<Ty>) -> (Ty, Vec<Origin>) {
        let tr = of.name.0.clone();
        let shown = tr.rsplit("::").next().unwrap_or(&tr).to_string();
        let name = crate::same_names::plain(&method.0);
        let fail = |c: &mut Self| {
            c.check_args_read(args);
            unknown()
        };
        if !self.traits.contains_key(&tr) || self.find_gscope(&tr).is_some() {
            self.err(&of.name.1, format!("`{shown}` is not a trait"))
                .label("behind `as` stands the name of a trait")
                .help("`(value as Trait).method()` says which trait the method is from".to_string());
            return fail(self);
        }
        let Some(sig) = self.traits[&tr].methods.iter().find(|(n, _)| *n == crate::ast::base_method_name(&method.0)).map(|m| m.1.clone()) else {
            self.err(&method.1, format!("trait `{shown}` has no method `{name}`"));
            return fail(self);
        };
        if sig.receiver.is_none() {
            self.err(&method.1, format!("`{name}` of the trait `{shown}` does not take `this`, so it is a function of the type"))
                .help(format!("call it on the type: `(MyType as {shown})::{name}(...)`"));
            return fail(self);
        }
        // The arguments of the trait; the declaration with them has a name of its own
        // when they have defaults (see trait_defaults.rs).
        let marked = format!("{tr}{}", crate::types::TRAIT_MARK);
        let with_args = if self.traits.contains_key(&marked) { marked } else { tr.clone() };
        let params = self.traits[&with_args].params.len();
        let mut want: Vec<Type> = Vec::new();
        if !of.args.is_empty() {
            if of.args.len() != params {
                self.err(&of.name.1, match params {
                    0 => format!("trait `{shown}` takes no type arguments"),
                    n => format!("trait `{shown}` has {n} type argument(s), but {} were given", of.args.len()),
                });
                return fail(self);
            }
            for a in &of.args {
                let Some(t) = self.resolve_type(a, false, false) else { return fail(self) };
                want.push(t.base);
            }
        }
        if let Expr::Var(n) = &recv.0 {
            if self.lookup(n).is_none() && (self.find_gscope(n).is_some() || Type::from_name(n).is_some() || self.struct_ids.contains_key(n) || self.enum_ids.contains_key(n)) {
                self.err(&recv.1, format!("`{n}` is a type, but `.` needs a value"))
                    .help(format!("a method is called on a value: `(value as {shown}).{name}(...)`; a function of the type is `({n} as {shown})::...`"));
                return fail(self);
            }
        }
        let mut t = self.peek_type(&strip_marker(recv)).base;
        if t == Type::Unknown {
            // (the error is in the value itself)
            self.check_expr(recv, None, Ctx::Read);
            self.take_origins();
            return fail(self);
        }
        let given = t;
        let has = |c: &mut Self, t: Type| match want.is_empty() {
            true => crate::types::implements(t, &tr) || crate::types::implements(t, &with_args),
            false => c.trait_args_of(t, &with_args).iter().any(|h| c.fit_args(h, &want).is_some()),
        };
        for _ in 0..deref_check::MAX_DEREFS {
            if has(self, t) {
                break;
            }
            let inner = match Self::ref_depth(t).and_then(|_| t.amp()) {
                Some(i) => Some(i.0),
                None => self.method_step(t),
            };
            t = match inner {
                Some(n) => n,
                None => break,
            };
        }
        if !has(self, t) {
            let full = if want.is_empty() { shown.clone() } else { format!("{shown}<{}>", want.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(", ")) };
            let e = self.err(&recv.1, format!("`{given}` does not have the trait `{full}`"));
            match given {
                Type::Param(p) => e.help(format!("ask for it: `where {} : {full}`", crate::types::param_name(p))),
                _ => e.help(format!("add `impl {full} for {given} {{ ... }}`")),
            };
            return fail(self);
        }
        let mut chosen = method.0.clone();
        // (a program that was already lowered has the name of the chosen impl)
        if let (false, false, true) = (want.is_empty(), matches!(t, Type::Param(_)), self.op_sugar) {
            if let Some(v) = self.variant_of(t, &with_args, &method.0, &want) {
                chosen = v;
            }
        }
        let at = (method.1.start, method.1.end);
        let bound = if want.is_empty() && crate::types::implements(t, &tr) { tr } else { with_args };
        self.chosen_trait.insert(at, bound);
        let result = self.method_call(recv, &(chosen.clone(), method.1.clone()), targs, args, false, span, expected);
        // (the call may have chosen one impl of a generic trait itself: `convert[f64]`)
        if self.op_sugar && chosen != method.0 {
            if !self.op_uses.contains_key(&at) {
                self.op_uses.insert(at, OpUse::Rename(chosen));
            }
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn method_call(
        &mut self,
        recv: &Spanned<Expr>,
        method: &Spanned<String>,
        targs: &[Spanned<TypeExpr>],
        args: &[Spanned<Expr>],
        path: bool,
        span: &Span,
        expected: Option<Ty>,
    ) -> (Ty, Vec<Origin>) {
        if path {
            if let Expr::Var(tn) = &recv.0 {
                if self.lookup(tn).is_none() {
                    if self.traits.contains_key(tn) && self.find_gscope(tn).is_none() {
                        // `Pilot::fly(h)` of Rust: one way to choose a trait is enough.
                        let shown = tn.rsplit("::").next().unwrap_or(tn).to_string();
                        let takes = self.traits[tn].methods.iter().find(|(n, _)| crate::same_names::plain(n) == method.0).map(|m| m.1.receiver.is_some());
                        let e = self.err(span, format!("a trait is chosen with `as`, not with `{shown}::`"));
                        match (takes, args.split_first()) {
                            (Some(false), _) => e.help(format!("write the type: `(MyType as {shown})::{}(...)`", method.0)),
                            (_, Some((this, rest))) => {
                                let value = expr_text(&strip_marker(this).0).unwrap_or_else(|| "value".to_string());
                                e.help(format!("write `({value} as {shown}).{}({})`", method.0, if rest.is_empty() { "" } else { "..." }))
                            }
                            _ => e.help(format!("write `(value as {shown}).{}(...)`", method.0)),
                        };
                        self.check_args_read(args);
                        return unknown();
                    }
                    let t = match Type::from_name(tn) {
                        Some(t) => Some(t),
                        None if self.same_names.contains_key(&method.0) => self.param_named(tn, &recv.1).map(Type::Param),
                        None => None,
                    };
                    if let Some(named) = t.and_then(|t| self.pick_same(t, method, false)) {
                        return self.method_call(recv, &named, targs, args, path, span, expected);
                    }
                }
            }
        }
        // `c.fetchAdd(1)`: the receiver is the `Atomic` itself, not its value.
        self.op_recvs.insert((recv.1.start, recv.1.end));
        match method.0.as_str() {
            "copy" => return self.builtin_copy(recv, args, span),
            // `p.isNull()`: whether a pointer points to nothing (address 0), like Rust.
            "isNull" if !path && matches!(self.peek_type_in(recv, Ctx::Read).base, Type::Ptr(_)) => {
                self.check_expr(recv, None, Ctx::Read);
                self.take_origins();
                if !args.is_empty() {
                    self.err(span, "`isNull()` takes no arguments");
                    self.check_args_read(args);
                }
                self.builtins.insert((span.start, span.end));
                return plain(Type::Bool);
            }
            // `p.readVolatile()` / `p.writeVolatile(v)`: one access of the memory, never
            // left out or merged by the optimizer (registers of a chip), like Rust.
            "readVolatile" | "writeVolatile" if !path && matches!(self.peek_type_in(recv, Ctx::Read).base, Type::Ptr(_)) => {
                let t = self.check_expr(recv, None, Ctx::Read);
                self.take_origins();
                self.builtins.insert((span.start, span.end));
                self.require_unsafe(&method.1);
                let Some((elem, writable)) = t.base.ptr() else { return unknown() };
                let scalar = elem.is_int() || elem.is_float() || elem == Type::Bool || matches!(elem, Type::Ptr(_));
                if !scalar {
                    self.err(&method.1, format!("`{}` reads or writes one number, `bool` or pointer, not `{}`", method.0, Ty::value(elem)));
                }
                if method.0 == "readVolatile" {
                    if !args.is_empty() {
                        self.err(span, "`readVolatile()` takes no arguments");
                        self.check_args_read(args);
                    }
                    return plain(elem);
                }
                if !writable {
                    self.err(&method.1, "`writeVolatile` needs a pointer through which data may be written (`*mut`)");
                }
                if args.len() != 1 {
                    self.err(span, "`writeVolatile` takes the value to write: `p.writeVolatile(v)`");
                    self.check_args_read(args);
                } else {
                    self.check_expr_expect(&args[0], Ty::value(elem), Ctx::Read);
                    self.take_origins();
                }
                return plain(Type::Void);
            }
            // `p.readUnaligned()` / `p.writeUnaligned(v)`: like `ptr::read` / `ptr::write`
            // (a bitwise copy, nothing is cleaned up), but `p` may be any address
            // (a field of a packed struct, a place in a buffer), like Rust.
            "readUnaligned" | "writeUnaligned" if !path && matches!(self.peek_type_in(recv, Ctx::Read).base, Type::Ptr(_)) => {
                let t = self.check_expr(recv, None, Ctx::Read);
                self.take_origins();
                self.builtins.insert((span.start, span.end));
                self.require_unsafe(&method.1);
                let Some((elem, writable)) = t.base.ptr() else { return unknown() };
                if method.0 == "readUnaligned" {
                    if !args.is_empty() {
                        self.err(span, "`readUnaligned()` takes no arguments");
                        self.check_args_read(args);
                    }
                    return plain(elem);
                }
                if !writable {
                    self.err(&method.1, "`writeUnaligned` needs a pointer through which data may be written (`*mut`)");
                }
                if args.len() != 1 {
                    self.err(span, "`writeUnaligned` takes the value to write: `p.writeUnaligned(v)`");
                    self.check_args_read(args);
                } else {
                    // The value now belongs to the place `p`.
                    self.own_site(&args[0]);
                    self.check_expr_expect(&args[0], Ty::value(elem), Ctx::Own);
                    self.literal_own_check(&args[0], "{}");
                    self.take_origins();
                }
                return plain(Type::Void);
            }
            "drop" if !path && args.is_empty() => {
                let t = self.peek_type_in(recv, Ctx::Read);
                if !t.is_unknown() && crate::types::implements(t.base, "std::core::Drop") {
                    self.err(&method.1, "`drop` is called automatically and cannot be called by hand")
                        .label(format!("`{}` is cleaned up when its owner ends", t.base))
                        .help("it is cleaned up when the variable that owns it ends (at the end of its block); to end it sooner, give it away with `own` or assign another value to the variable");
                    return unknown();
                }
            }
            _ => {}
        }

        // `i32::parse(text)` – a function of a built-in type,
        // `E::count()`, `E::fromIndex(i)` for a type parameter `E : Enum`.
        if let Expr::Var(tn) = &recv.0 {
            if self.lookup(tn).is_none() {
                if let Some(t) = Type::from_name(tn) {
                    // `string::format(...)`, `i32::default()`: a function from an `impl` for the type.
                    let from_impl = crate::types::type_key(t).and_then(|k| self.methods.get(&(k, method.0.clone()))).is_some_and(|m| m.receiver.is_none());
                    if from_impl {
                        if !path {
                            self.err(&method.1, "Flint uses `::` for things of a type (`.` is for values)")
                                .help(format!("write `{tn}::{}(...)`", method.0));
                        }
                        self.builtin_statics.insert((span.start, span.end), format!("{tn}::{}", method.0));
                        self.targs_used.insert((method.1.start, method.1.end));
                        let callee = (Expr::Path { ty: (tn.clone(), recv.1.clone()), targs: Vec::new(), name: method.clone(), fn_targs: targs.to_vec() }, recv.1.start..method.1.end);
                        self.call_expected = expected;
                        return self.call(&callee, args, span);
                    }
                    return self.type_function(t, method, args, span);
                }
                if let Some(p) = self.param_named(tn, &recv.1) {
                    // `T::make()`: a trait method without `this`.
                    if let Some(sig) = self.param_method(p, &method.0, span).filter(|s| s.receiver.is_none()) {
                        if !path {
                            self.err(&method.1, "Flint uses `::` for things of a type (`.` is for values)")
                                .help(format!("write `{tn}::{}(...)`", method.0));
                        }
                        self.trait_statics.insert((span.start, span.end), crate::types::param_name(p));
                        if let Some(t) = self.param_trait(p, &method.0) {
                            self.unsafe_call(&format!("{t}::{}", method.0), span);
                        }
                        let what = format!("`{tn}::{}`", method.0);
                        let mut sig = sig;
                        // `T::read(mut d)` with type parameters of its own (`own Self fn read<D>(mut D d)`):
                        // they come from the arguments, like in a call of a method.
                        if let Some(gp) = self.param_method_generics(p, &method.0) {
                            self.targs_used.insert((method.1.start, method.1.end));
                            if !self.give_targs(&gp, targs, span, &what) {
                                self.check_args_read(args);
                                return unknown();
                            }
                            self.outer_env = Some(self.trait_method_env(p, &method.0));
                            let Some(env) = self.infer_generic_env(&gp, &sig.params, sig.ret, args, span, expected, &what, &method.0) else {
                                self.check_args_read(args);
                                return unknown();
                            };
                            let (generic_sig, generic_ret) = (sig.params.clone(), sig.ret.base);
                            sig.params = sig.params.iter().map(|p| self.subst_ty(*p, &env)).collect();
                            sig.ret = self.subst_ty(sig.ret, &env);
                            self.note_generic_call(&gp, &env, span);
                            self.trait_calls.insert((span.start, span.end));
                            self.note_unheld(&gp, &generic_sig, generic_ret, &env, span);
                            self.note_static_args(&gp, &generic_sig, span, &what);
                        }
                        let ft = Ty::value(intern_fn(sig.params.clone(), sig.ret));
                        self.call_key = self.param_trait(p, &method.0).map(|t| format!("{t}::{}", method.0));
                        return self.call_with(ft, args, span, what, Vec::new());
                    }
                }
                if let Some(GScope::Type(t)) = self.find_gscope(tn) {
                    if matches!(method.0.as_str(), "count" | "fromIndex") {
                        if crate::types::implements(t, "std::core::Enum") {
                            if !path {
                                self.err(&method.1, "Flint uses `::` for things of a type (`.` is for values)")
                                    .help(format!("write `{tn}::{}(...)`", method.0));
                            }
                            let is_param = matches!(t, Type::Param(_));
                            let src = if is_param { tn.clone() } else { t.to_string() };
                            return self.enum_builtin_static(&src, t, method, args, span, is_param);
                        }
                    }
                }
                if let (true, Some(GScope::Type(Type::Param(p)))) = (crate::assoc_consts::is_const_name(&method.0), self.find_gscope(tn)) {
                    self.param_method_missing(p as usize, method);
                    return unknown();
                }
                if path {
                    self.err(&recv.1, format!("`{tn}` is not a type"))
                        .help("`::` goes after the name of a type or a module, e.g. `i32::parse(text)`");
                    return unknown();
                }
            } else if path {
                // `p::sum()` on a variable.
                self.err(&recv.1, format!("`{tn}` is a value, not a type"))
                    .help(format!("for a value write `{tn}.{}(...)`", method.0));
            }
        }

        // Find the struct without using the receiver yet.
        self.prefill_derefs(&recv.0);
        if let Some(open) = self.open_expr(recv) {
            // `r.name.append("x")` through a borrow: `(*r).name.append("x")`.
            return self.method_call(&open, method, targs, args, path, span, expected);
        }
        // `(*b).m()` goes through `deref_place_type`, which records the `*`.
        let mut place = if is_deref_place(&recv.0) { None } else { self.expr_place(&recv.0) };
        if place.is_some() {
            self.check_place_indexes(&recv.0);
        }
        let recv_ty = match &place {
            Some(p) => p.ty,
            None => {
                // Not a place (e.g. a call): its type decides the struct.
                let t = self.peek_type(recv);
                if t.is_unknown() {
                    self.check_args_read(args);
                    return unknown();
                }
                t
            }
        };
        if let Some(n) = Self::ref_depth(recv_ty.base) {
            // `r.len()` through a borrow: `(*r).len()`.
            let open = self.open_ref(recv, n);
            return self.method_call(&open, method, targs, args, path, span, expected);
        }
        self.note_members(recv_ty.base, method);
        let behind_ref = self.behind_ref(&recv.0);
        if place.is_some() {
            self.note_one_access(recv, recv_ty.base);
        }
        let mut recv_ty = recv_ty;
        let mut b = recv_ty.base;
        if let Some(named) = self.pick_same(b, method, true) {
            return self.method_call(recv, &named, targs, args, path, span, expected);
        }
        // A method of the program's own (`impl`) wins over a built-in one.
        // (also a method of a generic trait, named after the impl's arguments: `asRef[u8[]]`)
        // An array is lent as a slice without a call, unlike a wrapper through `derefMut`.
        let as_slice = matches!(b, Type::Array(_));
        let builtin = !path && self.wants_builtin(b, &method.0, args);
        let mut own_method = !builtin && (self.method_at(b, &method.0).is_some() || !self.method_variants(b, &method.0).is_empty());
        // A method of the value inside a wrapper (`b.heal(5)` on a `Box<Player>`).
        // or of the slice of an array (`arr.first()`).
        // Neither a field nor a private method of the wrapper stands in its way (like Rust).
        if !builtin && (!own_method || self.hidden_method(b, method)) && matches!(b, Type::Struct(_) | Type::Array(_)) && !self.function_field(b, method) {
            if let Some(inner) = self.deref_for_method(b, method) {
                recv_ty = Ty::value(inner);
                b = inner;
                own_method = true;
                if let Some(p) = &mut place {
                    p.ty = recv_ty;
                }
            }
        }
        // `compare` / `equals` of the built-in traits on built-in types.
        let builtin_trait = !own_method && match method.0.as_str() {
            "compare" => b.is_numeric() || b == Type::Str || b == Type::Char,
            "equals" => !matches!(b, Type::Struct(_) | Type::Param(_) | Type::Unknown | Type::Result(_)) && comparable(b),
            _ => false,
        };
        if builtin_trait {
            self.check_expr(recv, None, Ctx::Read);
            self.take_origins();
            if args.len() != 1 {
                self.err(span, format!("`{}` takes 1 argument (the other value), but {} were given", method.0, args.len()));
                self.check_args_read(args);
            } else {
                self.check_expr_expect(&strip_marker(&args[0]), Ty::value(b), Ctx::Read);
                self.take_origins();
            }
            self.builtins.insert((span.start, span.end));
            return plain(if method.0 == "compare" { Type::I32 } else { Type::Bool });
        }
        if method.0 == "index" && !own_method && matches!(b, Type::Enum(_)) && crate::types::implements(b, "std::core::Enum") {
            self.check_expr(recv, None, Ctx::Read);
            self.take_origins();
            if !args.is_empty() {
                self.err(span, format!("`index` takes no arguments, but {} were given", args.len()));
                self.check_args_read(args);
            }
            self.builtins.insert((span.start, span.end));
            return plain(Type::Usize);
        }
        if method.0 == "toString" && !own_method && b != Type::Writer && (printable(b) || b == Type::Unknown) {
            self.check_expr(recv, None, Ctx::Read);
            self.take_origins();
            if !args.is_empty() {
                self.err(span, format!("`toString` takes no arguments, but {} were given", args.len()));
                self.check_args_read(args);
            }
            self.builtins.insert((span.start, span.end));
            let t = self.heap_string(&method.1, "`toString()`");
            return plain(t);
        }
        if b == Type::Writer && method.0 == "write" {
            return self.writer_method(recv, method, args, span);
        }
        if let (Type::Result(id), false) = (b, own_method) {
            return self.result_method(recv, id, method, args, span);
        }
        if let Some(inner) = self.option_inner(b).filter(|_| !own_method) {
            return self.option_method(recv, inner, method, args, span);
        }
        let sid = match recv_ty.base {
            Type::Struct(_) | Type::Enum(_) => Some(recv_ty.base),
            Type::Param(_) => None,
            // A trait method of a built-in type (`impl Twice for i32`). A `Writer` is text
            // while the program runs: the run time is told the type.
            t if own_method && crate::types::IMPL_BUILTINS.contains(&t) => {
                if t == Type::Writer {
                    self.slice_methods.insert((method.1.start, method.1.end), "Writer".to_string());
                }
                Some(t)
            }
            // A trait method of a slice type (`impl AsBytes for u8[]`).
            // A trait method of every array (`impl<T, usize N> AsRef<T[]> for T[N]`).
            Type::Array(_) | Type::Slice(_) if own_method => Some(recv_ty.base),
            // A trait method of a tuple type (`impl MyTrait for (string, u16)`).
            Type::Tuple(_) | Type::Result(_) if own_method => Some(recv_ty.base),
            // A method of a blanket impl (`impl<T> Describe for T`) on any other type.
            t if own_method && !self.blanket_names(t, &method.0).is_empty() => Some(t),
            _ => {
                if !recv_ty.is_unknown() {
                    let help = if b.is_numeric() || b == Type::Bool {
                        "it has the methods `toString()`, `equals(other)`, `copy()` (numbers also `compare(other)`)"
                    } else if b == Type::Str {
                        "a string has the methods `compare(other)`, `equals(other)`, and `toString()`; to read a number from it use e.g. `i32::parse(text)`"
                    } else if matches!(b, Type::Tuple(_)) {
                        "a tuple has its parts `.0`, `.1`... and `copy()`; give it more methods with a trait: `impl MyTrait for (i32, i32) { ... }`"
                    } else if is_array_like(b) {
                        "an array has `.len` (no parentheses) and `copy()`"
                    } else {
                        "every value has the method `copy()`"
                    };
                    self.err(&method.1, format!("`{recv_ty}` has no method `{}`", method.0))
                        .help(help);
                }
                self.check_args_read(args);
                return unknown();
            }
        };

        // A type with several impls of a generic trait (`Scale<f64>`, `Scale<V>`):
        // the method of the impl that fits the arguments (`scale[f64]`).
        let picked;
        let method = match sid {
            Some(t) if !path => match self.pick_variant(t, method, args) {
                Some(name) => {
                    picked = (name, method.1.clone());
                    &picked
                }
                None => method,
            },
            _ => method,
        };
        // Arrays and slices do not know the type of their elements while the
        // program runs: it is told whose method this is (`T[]`, `u8[]`, `T[N]`).
        if let Some(t @ (Type::Array(_) | Type::Slice(_) | Type::Tuple(_) | Type::Result(_))) = sid.filter(|t| self.method_at(*t, &method.0).is_some()) {
            let owner = self.method_owner(t, &method.0);
            self.slice_methods.insert((method.1.start, method.1.end), owner);
        }
        let found = match (sid, b) {
            (Some(t), _) => self.type_method(t, method, span),
            (None, Type::Param(p)) => {
                self.bound_choice = match self.chosen_trait.get(&(method.1.start, method.1.end)) {
                    Some(tr) => Some(tr.clone()),
                    None => self.pick_bound(p, &method.0, args),
                };
                let mut s = self.param_method(p, &method.0, span);
                if self.may_be_tuple(p) {
                    self.recv_params.insert((method.1.start, method.1.end), crate::types::param_name(p));
                }
                // A blanket impl gives the method to every type (`impl<T> Borrow<T> for T`).
                if s.is_none() && !path {
                    if let [only] = self.blanket_names(b, &method.0).as_slice() {
                        let m = (only.clone(), method.1.clone());
                        s = self.type_method(b, &m, span);
                        if s.is_some() && self.op_sugar && *only != method.0 {
                            self.op_uses.insert((method.1.start, method.1.end), op_traits::OpUse::Rename(only.clone()));
                        }
                    }
                }
                // `this.read(...)` of `own Result<usize, Self::Error> fn read(mut this, ...)`: the
                // result may keep what `this` holds, but it does not borrow `this` itself.
                if s.as_ref().is_some_and(|s| !s.ret.is_ref() && !shows_borrow(s.ret.base) && carries_borrow(s.ret.base)) {
                    self.content_results.insert((span.start, span.end));
                }
                if let Some(h) = self.variant_hints.get(&(span.start, span.end)).cloned() {
                    self.variant_hints.insert((method.1.start, method.1.end), h);
                }
                if let Some(h) = self.variant_defaults.get(&(span.start, span.end)).cloned() {
                    self.variant_defaults.insert((method.1.start, method.1.end), h);
                }
                s
            }
            _ => None,
        };
        if found.is_some() && self.picked.is_some() {
            // (a method of a `where` is there without the trait's `use`, as in Rust)
            let of = sid.or_else(|| (!matches!(b, Type::Param(p) if self.param_trait(p, &method.0).is_some())).then_some(b));
            let tr = of.and_then(|t| match self.method_key(t, &method.0) {
                Some(k) => self.impl_traits.get(*self.method_impl.get(&(k, method.0.clone()))?)?.clone(),
                None => self.blanket_names(t, &method.0).first().and_then(|n| self.blanket_methods.get(n)).map(|b| b.0.clone()),
            });
            if let Some(picked) = &mut self.picked {
                picked.entry((method.1.start, method.1.end)).or_default().extend(tr.map(|t| unused_use::plain_trait(&t).to_string()));
            }
        }
        if found.is_some() && crate::defs::enabled() {
            // (a method of a type is recorded by `type_method`)
            if let (None, Type::Param(p)) = (sid, b) {
                if let Some(tr) = self.param_trait(p, &method.0) {
                    crate::defs::record(&method.1, crate::defs::Target::TraitMethod(tr, method.0.clone()));
                }
            }
        }
        let Some(sig) = found else {
            let Some(sid) = sid else {
                if let Type::Param(p) = b {
                    self.param_method_missing(p, method);
                }
                self.check_args_read(args);
                return unknown();
            };
            let Type::Struct(sid) = sid else {
                let ename = sid.to_string();
                let base = self.base_type_name(sid);
                self.err(&method.1, format!("`{ename}` has no method `{}`", method.0))
                    .help(format!("an enum has the methods `toString()` and `copy()`; add your own with `impl {base} {{ ... }}`, or read the data of a variant with `match`"));
                self.check_args_read(args);
                return unknown();
            };
            // A field holding a function: `button.on_click()`.
            if let Some(ft) = self.field_ty(sid, &method.0) {
                if matches!(ft.base, Type::Func(_)) || self.callable(ft.base).is_some() {
                    if crate::defs::enabled() {
                        crate::defs::record(&method.1, crate::defs::Target::Field(self.base_struct_name(sid), method.0.clone()));
                    }
                    // Only the field is used, like in `(button.on_click)()`.
                    self.field_calls.insert((method.1.start, method.1.end));
                    let field = field_of(recv, method);
                    self.check_expr(&field, None, Ctx::Read);
                    self.take_origins();
                    self.const_call(None, span, "");
                    let what = format!("`{}`", method.0);
                    if let (Type::Closure(_) | Type::Param(_), Some((kind, sig))) = (ft.base, self.callable(ft.base)) {
                        let lent = self.call_closure(&field, ft.base, kind);
                        self.set_call_effects(None);
                        return self.call_with(Ty::value(sig), args, span, what, lent);
                    }
                    return self.call_with(ft, args, span, what, Vec::new());
                }
            }
            let sname = self.structs[&sid].name.clone();
            self.err(&method.1, format!("`{sname}` has no method `{}`", method.0));
            self.check_args_read(args);
            return unknown();
        };
        // A method with type parameters of its own: they come from the arguments.
        let mut sig = sig;
        let own_gp = match (sid, b) {
            (Some(t), _) => self.method_key(t, &method.0).and_then(|k| self.method_generics.get(&(k, method.0.clone())).map(|g| g.0.clone())),
            (None, Type::Param(p)) => self.param_method_generics(p, &method.0),
            _ => None,
        };
        // A variadic method (`out.format("{0}", x)`): the values after the fixed
        // parameters go to its pack, like in a call of a variadic function.
        let mkey = match (sid, b) {
            (Some(t), _) => Some(format!("{}::{}", self.method_owner(t, &method.0), method.0)),
            // In generic code: the method of the trait (`out.format(...)` with `where W : fmt::Write`).
            (None, Type::Param(p)) => self.param_trait(p, &method.0).map(|tr| format!("{tr}::{}", method.0)),
            _ => None,
        };
        let mut packed: Option<Vec<Spanned<Expr>>> = None;
        if let (Some(gp), Some(pi)) = (&own_gp, mkey.as_ref().and_then(|k| self.fn_packs.get(k).copied())) {
            let key = mkey.clone().unwrap_or_default();
            let what = format!("method `{}`", crate::ast::base_method_name(&method.0));
            if let Some(&fi) = self.format_fns.get(&key) {
                let shown = format!("{}.{}", expr_text(&recv.0).unwrap_or("x".to_string()), method.0);
                if !self.format_text_arg(&shown, fi, args, span) {
                    self.check_args_read(args);
                    return unknown();
                }
            }
            self.check_const_args(&key, args);
            // (the calls in a default body are noted under the name of the trait's method)
            let callee = self.default_methods.iter().find(|(m, _)| *m == key).map_or_else(|| key.clone(), |(_, d)| d.clone());
            self.const_calls.push(ConstCall { caller: self.cur_fn.clone(), callee, args: args.to_vec(), span: span.clone() });
            let scope = sid.and_then(|t| self.method_key(t, &method.0)).and_then(|k| self.method_generics.get(&(k, method.0.clone()))).map(|g| g.1.clone()).unwrap_or_default();
            let g = GenericFn { params: gp.clone(), scope, sig: sig.params.clone(), ret: sig.ret };
            self.targs_used.insert((method.1.start, method.1.end));
            let explicit = if targs.is_empty() { None } else { Some(targs) };
            let Some((params, ret, call_args)) = self.variadic_sig(&g, pi, explicit, args, span, None, &what, &key) else {
                return unknown();
            };
            sig = MethodSig { receiver: sig.receiver, params, ret };
            packed = Some(call_args);
        }
        let args: &[Spanned<Expr>] = match &packed {
            Some(v) => v,
            None => args,
        };
        let own_gp = if packed.is_some() { None } else { own_gp };
        if let Some(gp) = own_gp {
            let what = format!("method `{}`", crate::ast::base_method_name(&method.0));
            self.targs_used.insert((method.1.start, method.1.end));
            if !self.give_targs(&gp, targs, span, &what) {
                self.check_args_read(args);
                return unknown();
            }
            if let Some((key, targs)) = sid.and_then(|t| self.method_at(t, &method.0)) {
                let info = self.method_impl.get(&(key, method.0.clone())).and_then(|&i| self.impl_infos.get(i).cloned().flatten());
                self.outer_env = info.map(|i| Self::env_of(&i.params, &targs));
            } else if let (None, Type::Param(p)) = (sid, b) {
                self.outer_env = Some(self.trait_method_env(p, &method.0));
            }
            let Some(mut env) = self.infer_generic_env(&gp, &sig.params, sig.ret, args, span, expected, &what, &method.0) else {
                self.check_args_read(args);
                return unknown();
            };
            if let Some(t) = sid {
                self.refine_literal_args(t, &method.0, args, &sig.params, &mut env);
            }
            let generic_sig = sig.params.clone();
            let shown = sig.ret.is_ref() || shows_borrow(sig.ret.base);
            let generic_ret = sig.ret.base;
            sig = MethodSig {
                receiver: sig.receiver,
                params: sig.params.iter().map(|p| self.subst_ty(*p, &env)).collect(),
                ret: self.subst_ty(sig.ret, &env),
            };
            if let Some(t) = sid {
                self.check_outer_bounds(t, &method.0, &env, span);
            }
            if !shown && carries_borrow(sig.ret.base) {
                self.content_results.insert((span.start, span.end));
            }
            self.note_generic_call(&gp, &env, span);
            if sid.is_none() {
                self.trait_calls.insert((span.start, span.end));
            }
            // `nextKey<K>(mut this, own K seed)`: `this` has no place for a `K`, a type that
            // only this call knows (as in Rust, where its lifetime has nothing to do with `this`).
            let own: Vec<&str> = gp.iter().map(|g| g.0.as_str()).collect();
            let of_call = |t: Type| {
                let (mut types, mut lens) = (Vec::new(), Vec::new());
                crate::types::params_in(t, &mut types, &mut lens);
                !shows_borrow(t) && !types.is_empty() && types.iter().all(|n| own.contains(&n.as_str()))
            };
            let free = generic_sig.iter().enumerate().filter(|(_, p)| of_call(p.base)).map(|x| x.0).collect();
            self.free_args.insert((span.start, span.end), free);
            self.note_unheld(&gp, &generic_sig, generic_ret, &env, span);
            self.note_static_args(&gp, &generic_sig, span, &what);
        }
        // `V::default()` in a method of `impl<K, V> Entry<K, V>`: the types of the
        // impl's parameters at run time, from the type of the value.
        if let Some(t) = sid {
            if matches!(t, Type::Tuple(_) | Type::Result(_)) {
                // `this.name()` in the default body of a trait method: the exact type of `this`.
                let arg = self.rt_type_arg(t);
                self.generic_args.entry((span.start, span.end)).or_default().push(("Self".to_string(), arg));
            }
            let blanket = || self.blanket_methods.contains_key(&method.0).then_some(crate::types::BLANKET_KEY);
            let info = self.method_key(t, &method.0).or_else(blanket).and_then(|k| self.method_impl.get(&(k, method.0.clone())).copied()).and_then(|i| self.impl_infos.get(i).cloned().flatten());
            if let Some(info) = info.filter(|i| !i.params.is_empty()) {
                let vars: Vec<GP> = info.params.iter().map(|p| p.1).collect();
                let mut env = generics::Env::default();
                self.unify(info.self_ty, t, &mut env, &vars);
                let consts = self.const_args(&info.params, &env);
                if !consts.is_empty() {
                    self.generic_args.entry((span.start, span.end)).or_default().extend(consts);
                }
            }
        }
        let receiver = sig.receiver;
        let params = sig.params.clone();
        let ret = sig.ret;
        let fn_ty = Self::fn_value_type(&params, ret);
        let sname = b.to_string();
        let effects_key = sid.map(|t| format!("{}::{}", self.method_owner(t, &method.0), method.0));
        let known = self.expr_types.methods.entry((method.1.start, method.1.end)).or_insert(effects_key.clone());
        if *known != effects_key {
            *known = None;
        }
        let unsafe_key = match (&effects_key, b) {
            (Some(k), _) => Some(k.clone()),
            (None, Type::Param(p)) => self.param_trait(p, &method.0).map(|t| format!("{t}::{}", method.0)),
            _ => None,
        };
        if let Some(k) = unsafe_key {
            self.unsafe_call(&k, span);
        }
        let what = format!("method `{}`", crate::ast::base_method_name(&method.0));
        let m = method.0.clone();

        let mut recv_origins = Vec::new();
        // The arguments may still read a receiver that is lent for changing (two_phase.rs).
        let direct = as_slice || !self.derefs.contains_key(&(method.1.start, method.1.end));
        let mut two_phase = false;
        if matches!(receiver, Some(Mode::Read | Mode::Mut)) {
            // For the result: it may borrow from `this` (Rust's lifetime elision).
            self.call_recv.insert((span.start, span.end), (recv.clone(), b, span.clone(), receiver == Some(Mode::Mut)));
            if self.derefs.contains_key(&(method.1.start, method.1.end)) {
                self.deref_recv.insert((span.start, span.end));
            }
        }
        match receiver {
            None => {
                self.err(&method.1, format!("`{m}` has no `this`"))
                    .help(format!("call it as `{sname}::{m}(...)`"));
                self.check_args_read(args);
                return unknown();
            }
            // `this` – lent for reading; a temporary is simply read.
            Some(Mode::Read) => match place {
                Some(info) => {
                    self.record_field_derefs(&recv.0, false);
                    let part = field_chain(&recv.0).map(|(_, p)| p).unwrap_or_default();
                    let ok = self.check_part_not_moved(info.root, &part, &recv.1, false);
                    if !ok {
                        return unknown();
                    }
                    // Single values are read (copied); others are lent.
                    if matches!(info.ty.base, Type::Struct(_) | Type::Array(_) | Type::Tuple(_) | Type::Enum(_) | Type::Result(_)) {
                        self.unaligned(info.packed, info.ty.base, &recv.1, &format!("lend this value to `{m}`"));
                    }
                    self.const_global_use(info.root, &recv.1);
                    let root_ty = self.vars[info.root].ty;
                    if info.via_borrow && !root_ty.is_ref() {
                        self.access_part(info.root, &info.part, Access::Read, &recv.1);
                        recv_origins = self.field_borrow(&info, false, &recv.1);
                    } else if root_ty.is_ref() {
                        self.access_part(info.root, &info.part, Access::Read, &recv.1);
                        recv_origins = Self::with_mutability(self.origins_of(info.root), false);
                        if root_ty.reference == RefKind::Mut {
                            // While the result is used, nothing may change through `root`.
                            recv_origins.push(Origin::Local {
                                target: info.root,
                                part: info.part.clone(),
                                mutable: false,
                                span: recv.1.clone(),
                                reborrow: true,
                                lt: None,
                            });
                        }
                    } else {
                        self.access_part(info.root, &info.part, Access::Borrow, &recv.1);
                        recv_origins = vec![Origin::Local {
                            target: info.root,
                            part: info.part.clone(),
                            mutable: false,
                            span: recv.1.clone(),
                            reborrow: false,
                            lt: None,
                        }];
                    }
                }
                None if behind_ref => {
                    let t = self.deref_place_type(recv, false);
                    recv_origins = self.ref_borrow(recv, t, false, &recv.1).1;
                }
                None => {
                    let (t, o) = self.temp_receiver(recv, false);
                    if is_deref_place(&recv.0) && matches!(t.base, Type::Struct(_) | Type::Array(_) | Type::Tuple(_) | Type::Enum(_) | Type::Result(_)) {
                        let packed = self.packed_expr(&recv.0);
                        self.unaligned(packed, t.base, &recv.1, &format!("lend this value to `{m}`"));
                    }
                    recv_origins = Self::with_mutability(o, false);
                }
            },
            // `mut this` – lent for changing; the variable must allow changes.
            Some(Mode::Mut) => {
                self.index_for_change(&recv.0);
                if place.is_some() {
                    self.record_field_derefs(&recv.0, true);
                }
                if place.is_none() && is_deref_place(&recv.0) {
                    // `(*p).inc()` – changes the value through a pointer.
                    let t = self.deref_place_type(recv, true);
                    let packed = self.packed_expr(&recv.0);
                    self.unaligned(packed, t.base, &recv.1, &format!("lend this value to `{m}` for changing"));
                    if behind_ref {
                        if t.is_unknown() {
                            self.check_args_read(args);
                            return unknown();
                        }
                        recv_origins = self.ref_borrow(recv, t, true, &recv.1).1;
                        self.two_phase = direct && self.plain_receiver(recv);
                        return self.finish_method_call(effects_key, b, m, what, span, fn_ty, args, recv_origins);
                    }
                    return self.call_with(fn_ty, args, span, what, Vec::new());
                }
                let Some(info) = place else {
                    if matches!(recv.0, Expr::Field { .. } | Expr::Index { .. }) {
                        // `make().part.inc()` – a part of a temporary.
                        self.check_expr(recv, None, Ctx::Read);
                        self.take_origins();
                        self.err(&recv.1, format!("`{m}` changes `this`, but this is a part of a temporary value"))
                            .help("store the value in a variable first");
                        self.check_args_read(args);
                        return unknown();
                    }
                    // A temporary (`(Counter { n = 0 }).inc()`) lives until the end of
                    // the statement; a `mut` borrow returned by a call
                    // (`b.add(1).add(2)`) is passed on to the next call.
                    let (t, o) = self.temp_receiver(recv, true);
                    if t.reference == RefKind::Shared {
                        let text = place_text(&recv.0).map(|t| format!("`{t}`")).unwrap_or("this call".into());
                        self.err(&recv.1, format!("`{m}` changes `this`, but {text} only lends the value for reading"))
                            .help("the method that gives the value must return a borrow for changing (`mut T fn ...`)");
                        self.check_args_read(args);
                        return unknown();
                    }
                    recv_origins = Self::with_mutability(o, true);
                    return self.finish_method_call(effects_key, b, m, what, span, fn_ty, args, recv_origins);
                };
                let part = field_chain(&recv.0).map(|(_, p)| p).unwrap_or_default();
                if !self.check_part_not_moved(info.root, &part, &recv.1, false) {
                    return unknown();
                }
                let text = place_text(&recv.0).unwrap_or_default();
                if let Some(part) = self.read_borrow_part(&recv.0) {
                    self.err(&recv.1, format!("cannot call `{m}` on `{text}` (it changes `this`): `{part}` is a read borrow"))
                        .label("the field keeps a borrow only for reading")
                        .help("let the struct borrow for changing: `&'a mut T field;`, and lend the value with `mut`");
                    return self.call_with(fn_ty, args, span, what, Vec::new());
                }
                if !self.check_changeable(info.root, &recv.1, &format!("call `{m}` on `{text}` (it changes `this`)")) {
                    return self.call_with(fn_ty, args, span, what, Vec::new());
                }
                self.unaligned(info.packed, info.ty.base, &recv.1, &format!("lend `{text}` to `{m}` for changing"));
                self.access_part(info.root, &info.part, Access::BorrowMut, &recv.1);
                two_phase = direct && self.plain_receiver(recv);
                if info.via_borrow && !self.vars[info.root].ty.is_ref() {
                    recv_origins = self.field_borrow(&info, true, &recv.1);
                } else if self.vars[info.root].ty.reference == RefKind::Mut {
                    recv_origins = Self::with_mutability(self.origins_of(info.root), true);
                    recv_origins.push(Origin::Local {
                        target: info.root,
                        part: info.part.clone(),
                        mutable: true,
                        span: recv.1.clone(),
                        reborrow: true,
                        lt: None,
                    });
                } else {
                    recv_origins = vec![Origin::Local {
                        target: info.root,
                        part: info.part.clone(),
                        mutable: true,
                        span: recv.1.clone(),
                        reborrow: false,
                        lt: None,
                    }];
                }
            }
            // `own this` – the receiver is copied (copy struct) or given away.
            Some(Mode::Own) => {
                let t = Ty::value(b);
                // What it keeps stays borrowed by the result (`own Token fn next(own this)`,
                // `&'a mut V fn intoMut(own this)`).
                let temp = place.is_none();
                let mut kept = if temp { Vec::new() } else { self.carried(recv) };
                match (&recv.0, place) {
                    _ if t.is_copy() => {
                        self.check_expr(recv, None, Ctx::Read);
                    }
                    (Expr::Var(name), Some(info)) => {
                        let id = info.root;
                        if self.check_not_moved(id, &recv.1) {
                            if self.vars[id].global.is_some() {
                                if self.vars[id].global != Some(GlobalKind::Const) {
                                    self.global_give_away(id, &recv.1);
                                }
                            } else if self.vars[id].ty.is_ref() {
                                self.err(&recv.1, format!("`{m}` takes `own this`, but `{name}` is only borrowed"))
                                    .help(format!("call it on your own copy: `{name}.copy().{m}(...)`"));
                            } else {
                                self.access(id, Access::Move, &recv.1);
                                self.states[id] = VarState::Moved(span.clone());
                                self.moves.insert((recv.1.start, recv.1.end));
                            }
                        }
                    }
                    (Expr::Field { .. }, Some(_)) => {
                        // `p.name.intoBytes()`: the field is given away, the other
                        // fields of `p` stay usable (a partial move, like Rust).
                        self.peek_type_in(recv, Ctx::Read);
                        self.move_field(recv, &recv.1, false);
                    }
                    (_, Some(_)) => {
                        let text = place_text(&recv.0).unwrap_or_default();
                        self.check_expr(recv, None, Ctx::Read);
                        self.err(&recv.1, format!("`{m}` takes `own this`, which would take a value out of an array or from behind a pointer"))
                            .help(format!("call it on a copy: `{text}.copy().{m}(...)`"));
                    }
                    (Expr::Call(..) | Expr::MethodCall { .. }, None) => {
                        // `pick(a, b).consume()`: a borrowed value cannot be given away.
                        let (t, _) = self.temp_receiver(recv, false);
                        if t.is_ref() {
                            let text = place_text(&recv.0).map(|t| format!("`{t}`")).unwrap_or("this call".into());
                            self.err(&recv.1, format!("`{m}` takes `own this`, but {text} only lends the value"))
                                .label("borrowed, not owned")
                                .help(format!("call it on your own copy: `....copy().{m}(...)`"));
                        }
                    }
                    (_, None) => {
                        self.check_expr(recv, None, Ctx::Read);
                        if behind_ref {
                            self.deref_keep_err(&recv.1, t);
                        }
                    }
                }
                self.take_origins();
                if carries_borrow(b) {
                    if temp {
                        kept = self.carried(recv);
                    }
                    self.own_recv_kept.insert((span.start, span.end), kept);
                    let plain = match b {
                        Type::Struct(id) => crate::types::instance_of(id).is_none(),
                        Type::Enum(id) => crate::types::enum_instance_of(id).is_none(),
                        _ => false,
                    };
                    if plain {
                        self.own_recv_alone.insert((span.start, span.end));
                    }
                }
            }
        }
        self.two_phase = two_phase;
        self.finish_method_call(effects_key, b, m, what, span, fn_ty, args, recv_origins)
    }

    /// The receiver of a method that is not a variable: a call or a temporary
    /// value. Gives its type (a borrow stays a borrow) and what it borrows; a
    /// temporary that is not a borrow is `Origin::Temp`.
    /// `write`: the method changes `this` (`buf[1..3].reverse()`).
    /// Whether the argument `a` makes a value that nothing keeps.
    fn is_new_value(&mut self, a: &Spanned<Expr>) -> bool {
        match &a.0 {
            Expr::StructLit { .. } | Expr::Tuple(_) | Expr::Variant { args: VariantArgs::Tuple(..) | VariantArgs::Named(_), .. } => true,
            Expr::Call(..) | Expr::MethodCall { .. } => {
                let quiet = std::mem::replace(&mut self.peek_quiet, true);
                let t = self.peek_type_in(a, Ctx::Bind);
                self.peek_quiet = quiet;
                !t.is_ref() && !t.is_copy() && !t.is_unknown()
            }
            _ => false,
        }
    }

    fn temp_receiver(&mut self, recv: &Spanned<Expr>, write: bool) -> (Ty, Vec<Origin>) {
        let (t, o) = if let Expr::Slice { base, .. } = &recv.0 {
            // A part of an array or a list borrows it, like `s := a[1..3]`.
            let mut e = recv.clone();
            if let Expr::Slice { mutable, .. } = &mut e.0 {
                let indexed = !matches!(base.0, Expr::Array(_)) && {
                    let bt = self.peek_type(base).base;
                    self.range_indexer(bt).is_some()
                };
                *mutable = write && !indexed;
            }
            let t = self.check_expr(&e, None, Ctx::Bind);
            (t, self.take_origins())
        } else if matches!(recv.0, Expr::Call(..) | Expr::MethodCall { .. }) {
            self.chain_recv = true;
            let r = self.check_call(recv, Ctx::Read, None);
            self.chain_recv = false;
            if r.0.reference == RefKind::Mut {
                // A look at the type of the receiver may have marked it as copied.
                self.value_results.remove(&(recv.1.start, recv.1.end));
            }
            r
        } else if matches!(recv.0, Expr::Try(_)) {
            // `(try s.get()).len()`: it may be a borrow.
            self.marker_optional = Some((recv.1.start, recv.1.end));
            let t = self.check_expr(recv, None, Ctx::Bind);
            (t, self.take_origins())
        } else {
            let t = self.check_expr(recv, None, Ctx::Read);
            self.take_origins();
            (t, Vec::new())
        };
        if t.is_ref() {
            (t, o)
        } else {
            (t, vec![Origin::Temp(recv.1.clone())])
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_method_call(
        &mut self,
        effects_key: Option<String>,
        b: Type,
        m: String,
        what: String,
        span: &Span,
        fn_ty: Ty,
        args: &[Spanned<Expr>],
        recv_origins: Vec<Origin>,
    ) -> (Ty, Vec<Origin>) {
        match (&effects_key, b) {
            (None, Type::Param(_)) if self.const_ctx.is_some() && !matches!(m.as_str(), "compare" | "equals" | "toString") => {
                let ctx = self.const_ctx.unwrap();
                self.err(span, format!("the trait method `{m}` cannot be called in {ctx}"))
                    .help("only the methods of the built-in traits (`compare`, `equals`, `toString`) can be called here");
            }
            (None, _) => {}
            (Some(k), _) => {
                let k = k.clone();
                self.const_call(Some(&k), span, &what);
            }
        }
        self.set_call_effects(effects_key);
        if let (None, Type::Param(p)) = (&self.call_key, b) {
            // The lifetimes written in the trait.
            self.call_key = self.param_trait(p, &m).map(|t| format!("{t}::{m}"));
        }
        self.call_with(fn_ty, args, span, what, recv_origins)
    }

    /// Reports a value that `print` / `string::format` cannot show; returns whether it is fine.
    fn check_printable(&mut self, t: Ty, span: &Span, verb: &str) -> bool {
        let n0 = self.errors.len();
        if matches!(t.base, Type::Result(_)) {
            self.err(span, format!("cannot {verb} a `Result`: it may be an error"))
                .help("handle it first with `match`, `try` or `.or(default)`");
        } else if !printable(t.base) && matches!(t.base, Type::Tuple(_)) {
            self.err(span, format!("cannot {verb} a tuple containing a struct or a function (yet)"))
                .help(format!("{verb} its elements, e.g. `t.0`"));
        } else if !printable(t.base) && is_array_like(t.base) {
            self.err(span, format!("cannot {verb} an array of structs or functions (yet)"))
                .help(format!("{verb} its elements with `foreach`"));
        } else if !printable(t.base) && matches!(t.base, Type::Enum(_)) {
            self.err(span, format!("cannot {verb} `{t}`: a variant holds a struct or a function (yet)"))
                .help("read the data with `match` and use its parts");
        } else if matches!(t.base, Type::Func(_) | Type::Closure(_)) {
            self.err(span, format!("cannot {verb} a function"));
        } else if matches!(t.base, Type::Struct(_)) && !printable(t.base) {
            let header = match t.base {
                Type::Struct(s) => self.impl_header_example(s, "std::core::Printable"),
                _ => unreachable!(),
            };
            self.err(span, format!("cannot {verb} `{t}`: it does not have the trait `Printable`"))
                .help(format!("add `{header} {{ void fn write(this, mut Writer out) {{ out.format(\"...\", this.x); }} }}`, or {verb} its fields, e.g. `p.x`"));
        } else if matches!(t.base, Type::Param(_)) && !printable(t.base) {
            self.err(span, format!("cannot {verb} `{t}`: it can be any type"))
                .help(format!("require the trait: `where {t} : Printable`"));
        } else if t.base == Type::Void {
            self.err(span, format!("cannot {verb} a `void` value"));
        } else if matches!(t.base, Type::Ptr(_)) {
            self.err(span, format!("cannot {verb} a pointer"))
                .help(format!("{verb} the value it points to: `*p` (inside `unsafe`)"));
        }
        self.errors.len() == n0
    }

    /// `string::format(text, args...)` without its `impl` (`std::heap` is not used:
    /// `--no-heap`, `#![noStd]`).
    fn string_format(&mut self, args: &[Spanned<Expr>], span: &Span) -> (Ty, Vec<Origin>) {
        if self.heap_string(span, "`string::format`") != Type::Unknown {
            self.err(span, "`string::format` comes from `impl Format for string` of `std::heap`, which this file does not see")
                .help("add `use std::heap::Format;`");
        }
        self.check_args_read(args);
        unknown()
    }

    /// `out.write(value)`, `out.format(text, args...)` on a `mut Writer out`.
    fn writer_method(&mut self, recv: &Spanned<Expr>, method: &Spanned<String>, args: &[Spanned<Expr>], span: &Span) -> (Ty, Vec<Origin>) {
        self.check_expr(recv, None, Ctx::Read);
        self.take_origins();
        self.builtins.insert((span.start, span.end));
        match method.0.as_str() {
            "write" => {
                if args.len() != 1 {
                    self.err(span, format!("`write` takes 1 argument (the value), but {} were given", args.len()));
                }
                for a in args {
                    let a = strip_marker(a);
                    let t = self.check_expr(&a, None, Ctx::Read);
                    self.take_origins();
                    if !t.is_unknown() {
                        self.check_printable(t, &a.1, "write");
                    }
                }
            }
            m => {
                self.err(&method.1, format!("`Writer` has no method `{m}`"))
                    .help("`out.write(value)` adds a value, `out.format(text, args...)` adds formatted text");
                self.check_args_read(args);
            }
        }
        plain(Type::Void)
    }

    /// The format text and arguments of `string::format`, `print`, `panic`, `out.format`.
    fn check_format(&mut self, args: &[Spanned<Expr>]) {
        let Some((fmt, rest)) = args.split_first() else { return };
        self.check_expr_expect(fmt, Ty::value(Type::Str), Ctx::Read);
        self.take_origins();
        let mut kinds = Vec::new();
        for a in rest {
            let a = strip_marker(a);
            let t = self.check_expr(&a, None, Ctx::Read);
            self.take_origins();
            let ok = t.is_unknown() || self.check_printable(t, &a.1, "format");
            let t = Ty { base: std::iter::successors(Some(t.base), |t| t.amp().map(|x| x.0)).last().unwrap_or(t.base), ..t };
            let kind = if !ok || t.is_unknown() {
                None
            } else if t.base.is_int() {
                Some(crate::format::Kind::Int)
            } else if t.base.is_float() {
                Some(crate::format::Kind::Float)
            } else {
                Some(crate::format::Kind::Other)
            };
            kinds.push((kind, t, a.1.clone()));
        }
        // A literal format text is checked now; any other is checked when the program runs.
        if let Expr::Str(text) = &fmt.0 {
            match crate::format::parse(text) {
                Err(msg) => {
                    self.err(&fmt.1, format!("wrong format text: {msg}"));
                }
                Ok(pieces) => {
                    let mut used = vec![false; kinds.len()];
                    for p in &pieces {
                        let crate::format::Piece::Hole { index, spec, .. } = p else { continue };
                        let Some((kind, t, _)) = kinds.get(*index) else {
                            let n = kinds.len();
                            let have = match n {
                                0 => "no arguments were given after the text".to_string(),
                                1 => "only 1 argument was given, so only `{0}` exists".to_string(),
                                _ => format!("only {n} arguments were given, `{{0}}` to `{{{}}}`", n - 1),
                            };
                            self.err(&fmt.1, format!("the format text uses `{{{index}}}`, but {have}"))
                                .help("arguments are counted from 0: `{0}` is the first value after the text");
                            continue;
                        };
                        used[*index] = true;
                        if let (Some(kind), Some(spec)) = (kind, spec) {
                            if let Err(msg) = crate::format::check_spec(spec, *kind, &t.to_string()) {
                                let help = match kind {
                                    crate::format::Kind::Float => "D and X are for whole numbers; use `F0` for a float without decimals, or cast: `(i64)x`",
                                    _ => "only alignment works here, e.g. `{0,10}`",
                                };
                                self.err(&fmt.1, format!("`{{{index}}}`: {msg}")).help(help);
                            }
                        }
                    }
                    if let Some(i) = used.iter().position(|u| !u) {
                        let a = &kinds[i].2;
                        self.err(a, format!("this argument is never used: the format text has no `{{{i}}}`"))
                            .help(format!("add `{{{i}}}` to the text, or remove the argument"));
                    }
                }
            }
        }
    }

    /// `foreach (x in a..b)` written directly with ends that are not numbers
    /// (`'a'..'z'`): such a loop goes through the range value and its iterator.
    fn range_of_other_type(&mut self, lo: &Spanned<Expr>, hi: &Spanned<Expr>) -> bool {
        if is_untyped_literal(&lo.0) {
            return false;
        }
        let t = self.peek_type_in(lo, Ctx::Read);
        let _ = hi;
        !t.is_unknown() && !t.base.is_int() && crate::types::implements(t.base, "std::core::Step")
    }

    /// `i32::parse(text)`, `f64::parse(text)`, `bool::parse(text)` – gives `Result<T, string>`.
    fn type_function(&mut self, t: Type, method: &Spanned<String>, args: &[Spanned<Expr>], span: &Span) -> (Ty, Vec<Origin>) {
        if t == Type::Str && method.0 == "format" {
            return self.string_format(args, span);
        }
        let parsable = t.is_numeric() || t == Type::Bool;
        if method.0 != "parse" || !parsable {
            let help = if parsable {
                format!("`{t}` has the function `{t}::parse(text)`")
            } else {
                if t == Type::Str {
                    "`string` has the function `string::format(text, args...)`".to_string()
                } else {
                    "`parse` exists for number types and `bool`, e.g. `i32::parse(text)`".to_string()
                }
            };
            self.err(&method.1, format!("`{t}` has no function `{}`", method.0))
                .help(help);
            self.check_args_read(args);
            return unknown();
        }
        if args.len() != 1 {
            self.err(span, format!("`{t}::parse` takes 1 argument (the text), but {} were given", args.len()));
            self.check_args_read(args);
        } else {
            self.check_expr_expect(&args[0], Ty::value(Type::Str), Ctx::Read);
            self.take_origins();
        }
        self.builtins.insert((span.start, span.end));
        plain(intern_result(t, Type::Str))
    }

    /// `T` of an `Option<T>`; `None` for every other type.
    /// `Some(this.items[i].value)` where the `Option` keeps a borrow: the place
    /// is lent (also a number: the borrow points to it), with `mut` when the
    /// borrow is for changing (`Some(mut this.items[i].value)`).
    fn kept_borrow(&mut self, a: &Spanned<Expr>, b: usize, field: Option<&str>) -> Vec<Origin> {
        let (inner, mutable) = crate::types::borrow_info(b);
        let reference = if mutable { RefKind::Mut } else { RefKind::Shared };
        if mutable && !matches!(a.0, Expr::MutOf(_) | Expr::MutRef(_) | Expr::Slice { mutable: true, .. }) {
            self.check_expr(a, None, Ctx::Read);
            self.take_origins();
            match field {
                Some(f) => self
                    .err(&a.1, format!("field `{f}` keeps a borrow for changing, so the value must be lent with `mut`"))
                    .help(format!("write `{f} = mut {}`", expr_text(&a.0).unwrap_or("x".into()))),
                None => self
                    .err(&a.1, "this `Option` keeps a borrow for changing, so the value must be lent with `mut`")
                    .help("write `Some(mut ...)`"),
            };
            return Vec::new();
        }
        let inner_e = match &a.0 {
            Expr::MutOf(x) => (**x).clone(),
            Expr::MutRef(p) => p.to_expr(),
            _ => a.clone(),
        };
        // A slice borrows by itself: `Some(this[1..3])`, `Some(list.slice())`.
        let slice = matches!(inner, Type::Slice(_)) && matches!(inner_e.0, Expr::Slice { .. } | Expr::Call(..) | Expr::MethodCall { .. } | Expr::Deref(_) | Expr::AddrOf { mutable: false, raw: false, .. });
        if expr_to_place(&inner_e).is_none() && !slice {
            self.check_expr(a, None, Ctx::Read);
            self.take_origins();
            match field {
                Some(f) => self
                    .err(&a.1, format!("field `{f}` keeps a borrow, but this is a new value"))
                    .label("not a place to borrow")
                    .help(format!("store the value in a variable first and lend it: `{f} = x`; or make the field own its value (remove the lifetime)")),
                None => self
                    .err(&a.1, "this `Option` keeps a borrow, but this is a new value")
                    .label("not a place to borrow")
                    .help(format!("lend a part of a parameter (`Some(this.items[i])`), or return a new value with `own Option<{inner}> fn ...`")),
            };
            return Vec::new();
        }
        self.kept_borrows.insert((a.1.start, a.1.end));
        // (what a `&u8[3] r` borrows is kept in a slice field, not the variable `r`)
        if !matches!(inner, Type::Slice(_)) || self.peek_type(&inner_e).base.amp().is_none() {
            self.borrow_copy_at = Some((inner_e.1.start, inner_e.1.end));
        }
        self.check_expr_expect(a, Ty { base: inner, reference }, Ctx::Bind);
        self.borrow_copy_at = None;
        let origins = self.take_origins();
        self.lent_carried.insert((a.1.start, a.1.end), origins.clone());
        origins
    }

    /// `Option<V> fn get(this, K key)` without `own`: the result is a new
    /// `Option` that keeps a borrow of a `V` (Rust's `Option<&V>`), not a
    /// borrow of an `Option` somewhere; `mut Option<V> fn` lends it for changing.
    pub(crate) fn borrowing_option(&mut self, ret: Ty) -> Ty {
        if !ret.is_ref() {
            return ret;
        }
        // `Option<&mut T> fn`: the borrows inside are the result.
        if ret.reference == RefKind::Shared && crate::types::lends(ret.base) {
            return Ty::value(ret.base);
        }
        let Some(inner) = self.option_inner(ret.base) else { return ret };
        let Some(template) = self.generic_enums.get("Option").map(|g| g.template) else { return ret };
        // `mut Option<T[]> fn`: the slice itself is lent for changing.
        let inner = match inner {
            Type::Borrow(b) if matches!(crate::types::borrow_info(b).0, Type::Slice(_)) => crate::types::borrow_info(b).0,
            t => t,
        };
        let b = crate::types::intern_borrow(inner, ret.reference == RefKind::Mut);
        match self.instantiate_enum(template, vec![crate::types::GArg::Type(b)]) {
            Some(id) => Ty::value(Type::Enum(id)),
            None => ret,
        }
    }

    fn option_inner(&self, t: Type) -> Option<Type> {
        let Type::Enum(eid) = t else { return None };
        let (template, args) = crate::types::enum_instance_of(eid)?;
        if self.generic_enums.get("Option").map(|g| g.template) != Some(template) {
            return None;
        }
        match args.first() {
            Some(crate::types::GArg::Type(t)) => Some(*t),
            _ => None,
        }
    }

    /// Methods of `Option`: `or(default)`, `isSome()`, `isNone()`.
    fn option_method(&mut self, recv: &Spanned<Expr>, inner: Type, method: &Spanned<String>, args: &[Spanned<Expr>], span: &Span) -> (Ty, Vec<Origin>) {
        let expect_args = |c: &mut Self, n: usize| {
            if args.len() != n {
                c.err(span, format!("`{}` takes {n} argument(s), but {} were given", method.0, args.len()));
                c.check_args_read(args);
                false
            } else {
                true
            }
        };
        match method.0.as_str() {
            "isSome" | "isNone" => {
                self.check_expr(recv, None, Ctx::Read);
                self.take_origins();
                expect_args(self, 0);
                self.builtins.insert((span.start, span.end));
                plain(Type::Bool)
            }
            "or" if matches!(inner, Type::Borrow(_)) => {
                // `m.get(k).or(other)`: the borrow the `Option` keeps, or a borrow of `other`.
                let Type::Borrow(b) = inner else { unreachable!() };
                let (t, m) = crate::types::borrow_info(b);
                self.check_expr(recv, None, Ctx::Read);
                self.take_origins();
                let mut origins = self.carried(recv);
                if expect_args(self, 1) {
                    origins.extend(self.kept_borrow(&args[0], b, None));
                }
                self.builtins.insert((span.start, span.end));
                self.kept_borrows.insert((span.start, span.end));
                (Ty { base: t, reference: if m { RefKind::Mut } else { RefKind::Shared } }, origins)
            }
            "unwrap" | "expect" | "or" if inner.amp().is_some() && self.ref_root(&recv.0).is_some() => {
                // `o.unwrap()` with `Option<&mut i32> o`: the borrow it holds, lent on.
                self.check_expr(recv, None, Ctx::Read);
                self.take_origins();
                let t = self.take_ref(recv, inner, None).0;
                let mut kept = self.carried(recv);
                if method.0 == "or" {
                    if expect_args(self, 1) {
                        self.check_expr_expect(&args[0], Ty::value(inner), Ctx::Own);
                        self.take_origins();
                        kept.extend(self.carried(&args[0]));
                    }
                } else if expect_args(self, if method.0 == "unwrap" { 0 } else { 1 }) && method.0 == "expect" {
                    self.check_expr_expect(&args[0], Ty::value(Type::Str), Ctx::Read);
                    self.take_origins();
                }
                self.builtins.insert((span.start, span.end));
                self.lent_carried.insert((span.start, span.end), kept);
                (t, Vec::new())
            }
            "or" => {
                self.consume(recv, "`.or()`");
                if expect_args(self, 1) {
                    self.check_expr_expect(&args[0], Ty::value(inner), Ctx::Own);
                    self.take_origins();
                }
                self.builtins.insert((span.start, span.end));
                plain(inner)
            }
            "unwrap" | "expect" if matches!(inner, Type::Borrow(_)) => {
                // `m.get(k).unwrap()`: the borrow the `Option` keeps.
                let Type::Borrow(b) = inner else { unreachable!() };
                let (t, m) = crate::types::borrow_info(b);
                self.check_expr(recv, None, Ctx::Read);
                self.take_origins();
                if method.0 == "expect" && expect_args(self, 1) {
                    self.check_expr_expect(&args[0], Ty::value(Type::Str), Ctx::Read);
                    self.take_origins();
                } else if method.0 == "unwrap" {
                    expect_args(self, 0);
                }
                self.builtins.insert((span.start, span.end));
                self.kept_borrows.insert((span.start, span.end));
                let origins = self.carried(recv);
                (Ty { base: t, reference: if m { RefKind::Mut } else { RefKind::Shared } }, origins)
            }
            "unwrap" | "expect" => {
                self.consume(recv, if method.0 == "unwrap" { "`.unwrap()`" } else { "`.expect()`" });
                let n = if method.0 == "unwrap" { 0 } else { 1 };
                if expect_args(self, n) && n == 1 {
                    let t = self.check_expr(&args[0], Some(Ty::value(Type::Str)), Ctx::Read);
                    self.take_origins();
                    if !t.is_unknown() && t.base != Type::Str {
                        self.err(&args[0].1, format!("`expect` takes the message (a `string`), this is `{t}`"));
                    }
                }
                self.builtins.insert((span.start, span.end));
                plain(inner)
            }
            _ => {
                self.check_expr(recv, None, Ctx::Read);
                self.take_origins();
                let e = self.err(&method.1, format!("`Option` has no method `{}`", method.0));
                if method.0 == "isOk" || method.0 == "isErr" {
                    e.label("this is an `Option`, not a `Result`");
                }
                e.help("use `.or(default)`, `.unwrap()`, `.expect(message)`, `.isSome()`, `.isNone()`, `toString()`, or `match`");
                self.check_args_read(args);
                unknown()
            }
        }
    }

    /// Checks the default bodies of trait methods once, with `this` of the
    /// type `Self` (any type that has the trait), as generic code.
    fn check_trait_defaults(&mut self, program: &Program) {
        for t in &program.traits {
            let Some(info) = self.traits.get(&t.name.0) else { continue };
            if info.span.as_ref() != Some(&t.name.1) {
                continue;
            }
            let self_param = info.self_param;
            let sigs = info.methods.clone();
            let own = info.method_generics.clone();
            let mut scope = HashMap::default();
            scope.insert("Self".to_string(), GScope::Type(Type::Param(self_param)));
            // `Error::custom("...")` with `type Error : Error;`
            for tr in self.with_supers(&t.name.0).into_iter().rev() {
                for a in self.traits.get(&tr).map(|x| x.assoc.clone()).unwrap_or_default() {
                    let p = self.projected(self_param, &tr, &a);
                    scope.insert(a, GScope::Type(p));
                }
            }
            self.generic_scope.push(scope);
            self.self_lts = t.lts.iter().map(|l| l.0.clone()).collect();
            self.scope_lts = self.self_lts.clone();
            for m in &t.methods {
                if !m.has_body || self.in_part && !const_lens::runs_in_part(&m.func, Some(&t.name.0)) {
                    continue;
                }
                let Some((_, sig)) = sigs.iter().find(|(n, _)| *n == m.func.name.0) else { continue };
                let this = m.receiver.as_ref().map(|(mode, span)| (*mode, Type::Param(self_param), span.clone()));
                // The type parameters of the method itself.
                self.generic_scope.push(Self::params_scope(own.get(&m.func.name.0).map(|g| &g[..]).unwrap_or_default()));
                self.ret_trait = self.trait_rets.get(&format!("{}::{}", t.name.0, m.func.name.0)).cloned();
                self.this_names = self.names_of_trait(t);
                self.cur_fn = format!("{}::{}", t.name.0, m.func.name.0);
                self.run_body(&m.func, this, sig.params.clone(), sig.ret);
                self.generic_scope.pop();
            }
            self.generic_scope.pop();
        }
    }

    /// Methods of `Result`: `or(default)`, `isOk()`, `isErr()`.
    fn result_method(&mut self, recv: &Spanned<Expr>, id: usize, method: &Spanned<String>, args: &[Spanned<Expr>], span: &Span) -> (Ty, Vec<Origin>) {
        let (ok, _) = result_types(id);
        let expect_args = |c: &mut Self, n: usize| {
            if args.len() != n {
                c.err(span, format!("`{}` takes {n} argument(s), but {} were given", method.0, args.len()));
                c.check_args_read(args);
                false
            } else {
                true
            }
        };
        match method.0.as_str() {
            "isOk" | "isErr" => {
                self.check_expr(recv, None, Ctx::Read);
                self.take_origins();
                expect_args(self, 0);
                self.builtins.insert((span.start, span.end));
                plain(Type::Bool)
            }
            "or" => {
                self.consume(recv, "`.or()`");
                if expect_args(self, 1) {
                    self.check_expr_expect(&args[0], Ty::value(ok), Ctx::Own);
                    self.take_origins();
                }
                self.builtins.insert((span.start, span.end));
                plain(ok)
            }
            "unwrap" | "expect" => {
                self.consume(recv, if method.0 == "unwrap" { "`.unwrap()`" } else { "`.expect()`" });
                let n = if method.0 == "unwrap" { 0 } else { 1 };
                if expect_args(self, n) && n == 1 {
                    let t = self.check_expr(&args[0], Some(Ty::value(Type::Str)), Ctx::Read);
                    self.take_origins();
                    if !t.is_unknown() && t.base != Type::Str {
                        self.err(&args[0].1, format!("`expect` takes the message (a `string`), this is `{t}`"));
                    }
                }
                self.builtins.insert((span.start, span.end));
                plain(ok)
            }
            _ => {
                self.check_expr(recv, None, Ctx::Read);
                self.take_origins();
                self.err(&method.1, format!("`Result` has no method `{}`", method.0))
                    .help("use `.or(default)`, `.unwrap()`, `.expect(message)`, `.isOk()`, `.isErr()`, or `match`; a trait can give it more (`impl MyTrait for Result<i32, string> { ... }`)");
                self.check_args_read(args);
                unknown()
            }
        }
    }

    /// From here on, what is noted about places can be taken back (see `Noted`).
    fn mark_notes(&mut self) -> [Mark; 3] {
        [self.lit_types.mark(), self.borrows.mark(), self.op_uses.mark()]
    }

    fn undo_notes(&mut self, [lits, borrows, ops]: [Mark; 3]) {
        self.lit_types.undo(lits);
        self.borrows.undo(borrows);
        self.op_uses.undo(ops);
    }

    fn keep_notes(&mut self, [lits, borrows, ops]: [Mark; 3]) {
        self.lit_types.keep(lits);
        self.borrows.keep(borrows);
        self.op_uses.keep(ops);
    }

    /// Type of an expression without reporting anything or changing state.
    fn peek_type(&mut self, e: &Spanned<Expr>) -> Ty {
        self.peek_type_in(e, Ctx::Read)
    }

    /// Like `peek_type`, for an expression used in `ctx`.
    fn peek_type_in(&mut self, e: &Spanned<Expr>, ctx: Ctx) -> Ty {
        self.peek_type_for(e, None, ctx)
    }

    /// Like `peek_type_in`, for an expression used where a `want` is expected.
    fn peek_type_for(&mut self, e: &Spanned<Expr>, want: Option<Ty>, ctx: Ctx) -> Ty {
        let errors = self.errors.len();
        let snap = self.snapshot();
        let next_loan = self.next_loan;
        let noted = self.mark_notes();
        let optional = self.marker_optional;
        // (an arm of a `match` may leave a loop)
        let loops = self.loops.clone();
        let uses = self.one_access.clone();
        let t = match want {
            Some(w) => self.check_expr_expect(e, w, ctx),
            None => self.check_expr(e, None, ctx),
        };
        self.take_origins();
        self.one_access = uses;
        self.marker_optional = optional;
        self.loops = loops;
        self.undo_notes(noted);
        self.restore(&snap);
        self.next_loan = next_loan;
        let failed = self.errors.len() > errors;
        self.errors.truncate(errors);
        if failed && self.peek_quiet {
            return Ty::unknown();
        }
        if failed {
            // Check again for real, so the errors are reported once.
            self.check_expr(e, None, ctx);
            self.take_origins();
            return Ty::unknown();
        }
        t
    }

    /// The trait among the bounds of the type parameter `p` that has the method.
    fn param_trait(&self, p: usize, method: &str) -> Option<String> {
        crate::types::param_bounds(p).into_iter().find(|tr| self.traits.get(tr).is_some_and(|t| t.methods.iter().any(|(n, _)| n == method)))
    }

    /// The type parameter a name stands for: `T`, or `S::Error` (an associated type of one).
    fn param_named(&mut self, name: &str, span: &Span) -> Option<usize> {
        let base = name.split_once("::").and_then(|(b, a)| match self.find_gscope(b) {
            Some(GScope::Type(Type::Param(p))) => Some((p, b, a)),
            _ => None,
        });
        let t = match base {
            Some((p, b, a)) => self.assoc_of_param(p, b, a, span)?,
            None => match self.find_gscope(name)? {
                GScope::Type(t) => t,
                _ => return None,
            },
        };
        match t {
            Type::Param(p) => Some(p),
            _ => None,
        }
    }

    /// Reports a call of an `unsafe fn` (`alloc`, `Type::method`, `Trait::method`)
    /// outside of `unsafe { }`.
    fn unsafe_call(&mut self, key: &str, span: &Span) {
        if self.unsafe_depth > 0 {
            return;
        }
        let default = self.default_methods.iter().find(|(m, _)| m == key).map(|(_, d)| d.clone());
        if self.unsafe_fns.contains(key) || default.is_some_and(|d| self.unsafe_fns.contains(&d)) {
            let short = crate::ast::base_method_name(key.rsplit("::").next().unwrap_or(key)).to_string();
            self.err(span, format!("`{short}` is an `unsafe fn`, so it can be called only inside `unsafe {{ }}`"))
                .label("outside of `unsafe`")
                .help("its description says what must hold for the call to be correct, which the compiler cannot check; write `unsafe { ... }` around the call to show that you have checked it");
        }
    }

    fn call(&mut self, callee: &Spanned<Expr>, args: &[Spanned<Expr>], span: &Span) -> (Ty, Vec<Origin>) {
        if let Expr::Path { ty, targs, name, fn_targs } = &callee.0 {
            let owner = self.path_owner(&ty.0).map(|_| self.struct_ids.get(&ty.0).map(|&sid| Type::Struct(sid)).or_else(|| Type::from_name(&ty.0)));
            if let Some(named) = owner.flatten().and_then(|t| self.pick_same(t, name, false)) {
                let callee = (Expr::Path { ty: ty.clone(), targs: targs.clone(), name: named, fn_targs: fn_targs.clone() }, callee.1.clone());
                return self.call(&callee, args, span);
            }
        }
        let expected = self.call_expected.take();
        let fname = match &callee.0 {
            Expr::Var(n) => Some(n),
            Expr::GenericFn { name, .. } => Some(&name.0),
            _ => None,
        };
        // The function called by name (`println`, `log`, `Log::make`, `string::format`), for
        // its `const` parameters and pack.
        let ckey = match &callee.0 {
            Expr::Path { ty, name, .. } => Some((format!("{}::{}", ty.0, name.0), format!("{}::{}", ty.0.rsplit("::").next().unwrap_or(&ty.0), name.0))),
            _ => fname.filter(|n| self.lookup(n).is_none()).map(|n| (n.clone(), n.rsplit("::").next().unwrap_or(n).to_string())),
        };
        if let Some((n, shown)) = &ckey {
            if let Some(&fi) = self.format_fns.get(n.as_str()) {
                if !self.format_text_arg(shown, fi, args, span) {
                    self.check_args_read(args);
                    return unknown();
                }
            }
            self.check_const_args(n, args);
            if self.const_params.contains_key(n.as_str()) || self.fn_packs.contains_key(n.as_str()) || self.generic_fns.contains_key(n.as_str()) {
                self.const_calls.push(ConstCall { caller: self.cur_fn.clone(), callee: n.clone(), args: args.to_vec(), span: span.clone() });
            }
        }
        if let Some(n) = fname {
            if self.unsafe_depth == 0 && self.c_fns.contains(n) && self.lookup(n).is_none() {
                self.err(span, format!("`{n}` is a C function, so it can be called only inside `unsafe {{ }}`"))
                    .label("outside of `unsafe`")
                    .help("the compiler cannot check what C code does with memory; write `unsafe { ... }` around the call to show that you have checked it");
            }
        }
        if let Some((n, _)) = &ckey {
            self.unsafe_call(n, span);
        }
        // Generic functions: the type arguments are found first.
        match &callee.0 {
            Expr::Var(n) if self.lookup(n).is_none() && self.generic_fns.contains_key(n) => {
                let g = self.generic_fns[n].clone();
                return self.generic_call(&g, None, args, span, expected, format!("`{n}`"), n.clone());
            }
            Expr::GenericFn { name, targs } => {
                let Some(g) = self.generic_fns.get(&name.0).cloned() else {
                    self.err(&name.1, format!("`{}` is not a generic function", name.0))
                        .help(format!("remove the `<...>`: `{}(...)`", name.0));
                    self.check_args_read(args);
                    return unknown();
                };
                // `(X as Trait)::f(...)`: the type arguments of `f` itself may come from the arguments.
                if name.0.ends_with(OF_TRAIT) && targs.len() < g.params.len() && !self.fn_packs.contains_key(&name.0) {
                    let Some(gargs) = self.resolve_targs(&g.params[..targs.len()], targs, span, &format!("`{}`", name.0), false) else {
                        self.check_args_read(args);
                        return unknown();
                    };
                    self.given_env = Some(Self::env_of(&g.params[..targs.len()], &gargs));
                    return self.generic_call(&g, None, args, span, expected, format!("`{}`", name.0), name.0.clone());
                }
                return self.generic_call(&g, Some(targs), args, span, expected, format!("`{}`", name.0), name.0.clone());
            }
            Expr::Path { ty, targs, name, fn_targs } if self.generic_structs.contains_key(&ty.0) => {
                self.check_method_vis(&ty.0, name);
                return self.generic_static_call(ty, targs, name, fn_targs, args, span, expected);
            }
            Expr::Path { ty, name, fn_targs, .. } if self.path_owner(&ty.0).is_some_and(|sid| self.method_generics.contains_key(&(sid, name.0.clone()))) => {
                self.check_method_vis(&ty.0, name);
                let sid = self.path_owner(&ty.0).unwrap_or_default();
                let key = (sid, name.0.clone());
                let (gp, scope) = self.method_generics[&key].clone();
                let sig = self.methods[&key].clone();
                if sig.receiver.is_some() {
                    self.err(&name.1, format!("`{}` takes `this`; call it on a value", name.0))
                        .help(format!("e.g. `value.{}(...)`", name.0));
                    self.check_args_read(args);
                    return unknown();
                }
                let g = GenericFn { params: gp, scope, sig: sig.params, ret: sig.ret };
                return self.own_generic_call(&g, fn_targs, args, span, expected, format!("`{}::{}`", ty.0, name.0), format!("{}::{}", ty.0, name.0));
            }
            Expr::Path { ty, name, fn_targs, .. } if !fn_targs.is_empty() => {
                self.no_targs(&fn_targs[0].1, &format!("`{}::{}`", ty.0, name.0), &name.0);
                self.check_args_read(args);
                return unknown();
            }
            _ => {}
        }
        let what = match &callee.0 {
            Expr::Var(n) => format!("`{n}`"),
            Expr::Path { ty, name, .. } => format!("`{}::{}`", ty.0, name.0),
            Expr::GenericFn { name, .. } => format!("`{}`", name.0),
            _ => "this function".to_string(),
        };
        if matches!(&callee.0, Expr::Var(n) if n == "panic" && self.lookup(n).is_none()) {
            if args.is_empty() {
                self.err(span, "`panic` needs a message, e.g. `panic(\"index {0} is too big\", i)`");
            }
            if args.len() > 1 {
                // `panic(text, args...)` formats like `string::format` (no heap needed).
                self.builtins.insert((span.start, span.end));
                self.check_format(args);
                return plain(Type::Void);
            }
            for a in args {
                let t = self.check_expr(a, Some(Ty::value(Type::Str)), Ctx::Read);
                self.take_origins();
                if !t.is_unknown() && !self.is_text(t.base) {
                    self.err(&a.1, format!("`panic` needs a `string` message, but this is `{}`", t.base));
                }
            }
            return plain(Type::Void);
        }
        let print_name = match &callee.0 {
            Expr::Var(n) if n == "print" || n == "println" => Some(n.clone()),
            _ => None,
        };
        // `print`/`println` come from `std::console` (in the prelude); a `#![noStd]` module does not have them.
        if let Some(pn) = print_name.filter(|n| self.lookup(n).is_none() && !self.fn_types.contains_key(n.as_str())) {
            if self.vis.module_at(span.start).is_some_and(|(m, _)| self.vis.no_std_modules.contains(m)) {
                self.err(span, format!("a `#![noStd]` module cannot `{pn}`: there is no output without the standard library"))
                    .help("write to the chip's serial port (UART) through its registers instead");
                self.check_args_read(args);
                return unknown();
            }
        }
        self.in_callee = matches!(&callee.0, Expr::Var(_) | Expr::Path { .. });
        let ft = self.check_expr(callee, None, Ctx::Read);
        self.in_callee = false;
        self.take_origins();
        let key = match &callee.0 {
            Expr::Var(n) if self.lookup(n).is_none() => Some(n.clone()),
            Expr::Path { ty, name, .. } => Some(format!("{}::{}", ty.0, name.0)),
            _ => None,
        };
        if !ft.is_unknown() {
            self.const_call(key.as_deref(), span, &what);
        }
        if let (Type::Closure(_) | Type::Param(_), Some((kind, sig))) = (ft.base, self.callable(ft.base)) {
            let lent = self.call_closure(callee, ft.base, kind);
            self.set_call_effects(None);
            return self.call_with(Ty::value(sig), args, span, what, lent);
        }
        self.set_call_effects(key);
        self.variadic_call = matches!(&callee.0, Expr::Var(n) if self.c_variadic.contains(n) && self.lookup(n).is_none());
        self.call_with(ft, args, span, what, Vec::new())
    }

    /// The extra arguments of a C function with `...` (`printf`): values C
    /// knows (numbers, `bool`, pointers), passed as C passes them.
    fn check_variadic_args(&mut self, args: &[Spanned<Expr>]) {
        for a in args {
            let t = self.check_expr(a, amp_as_ptr(a), Ctx::Read);
            self.take_origins();
            if t.is_unknown() || matches!(t.base, Type::I128 | Type::U128) || !self.c_type(t.base, false) {
                if t.is_unknown() {
                    continue;
                }
                let help = if self.is_text(t.base) {
                    "C needs text as `*const u8` ending with a 0 byte: pass `s.cText()` of a `String`".to_string()
                } else {
                    "pass numbers, `bool` or pointers (a struct by its address `&x`)".to_string()
                };
                self.err(&a.1, format!("a value of type `{t}` cannot be given to a C function's `...`")).help(help);
            }
        }
    }

    /// Checks one argument against a parameter type; returns the origins of a borrow.
    fn check_arg(&mut self, a: &Spanned<Expr>, p: Ty, what: &str) -> Vec<Origin> {
        if p.reference == RefKind::Shared || p.base == Type::Str {
            // A read-only parameter: the result of a call is just lent for the call.
            self.marker_optional = Some((a.1.start, a.1.end));
        }
        self.check_arg_inner(a, p, what)
    }

    fn check_arg_inner(&mut self, a: &Spanned<Expr>, p: Ty, what: &str) -> Vec<Origin> {
        // `string` is copied, but it is checked like a read-only parameter: a
        // `String` is lent as `string`, `mut` and `own` are not needed.
        let p = if p.base == Type::Str { Ty { base: Type::Str, reference: RefKind::Shared } } else { p };
        let base = Ty::value(p.base);
        let text = match &a.0 {
            Expr::MutRef(place) => Some(place_string(place)),
            Expr::Slice { base, lo, hi, inclusive, .. } => place_text(&base.0).map(|b| {
                let part = |e: &Spanned<Expr>| expr_text(&e.0).unwrap_or("..".to_string());
                let op = if *inclusive { ".." } else { "..<" };
                format!("{b}[{}{op}{}]", part(lo), part(hi))
            }),
            Expr::Own(inner) => place_text(&inner.0),
            e => place_text(e),
        };
        let t = text.clone().unwrap_or_default();
        match p.reference {
            RefKind::Mut => {
                if self.callable(p.base).is_some() && self.is_new_fn(a) {
                    // `each(items, void fn(i32 x) => { sum += x; })`: a new function has no
                    // name to be marked; it lives for the call.
                    self.check_expr_expect(a, base, Ctx::Own);
                    return self.take_origins();
                }
                if !matches!(a.0, Expr::MutRef(_) | Expr::MutOf(_) | Expr::Legacy { .. } | Expr::Slice { mutable: true, .. }) {
                    match &text {
                        Some(t) if !matches!(a.0, Expr::Own(_)) => {
                            self.err(&a.1, format!("{what} changes this argument, so it must be marked `mut`"))
                                .label("lent for changing")
                                .help(format!("write `mut {t}`"));
                        }
                        _ if matches!(a.0, Expr::AddrOf { .. }) && matches!(p.base, Type::Ptr(_)) => {
                            let w = p.base.ptr().map(|(e, _)| crate::types::intern_ptr(e, true)).unwrap();
                            self.err(&a.1, format!("{what} changes the caller's pointer variable (`mut {}`), so it needs a variable lent with `mut`", p.base))
                                .help(format!("store the address in a `mut` pointer variable and pass `mut ptr`; if the function should only write the data, declare the parameter as `{w} name` (without `mut` in front)"));
                        }
                        _ if matches!(&a.0, Expr::AddrOf { mutable: true, raw: false, inner } if expr_text(&inner.0).is_some()) => {
                            let Expr::AddrOf { inner, .. } = &a.0 else { unreachable!() };
                            let t = expr_text(&inner.0).unwrap_or_default();
                            self.err(&a.1, format!("{what} has a parameter `mut {} x`, so the argument is lent with `mut`", p.base))
                                .help(format!("write `mut {t}`"));
                        }
                        _ => {
                            self.err(&a.1, format!("{what} changes this argument, so it needs a variable lent with `mut`"))
                                .help("store the value in a `mut` variable and pass `mut name`");
                        }
                    }
                    self.check_expr(&strip_marker(a), Some(base), Ctx::Read);
                    self.take_origins();
                    return Vec::new();
                }
                self.mut_arg = true;
                self.check_expr_expect(a, base, Ctx::Bind);
                self.mut_arg = false;
            }
            RefKind::Shared => {
                let a = &match &a.0 {
                    e if is_mut_arg(e) => {
                        self.err(&a.1, format!("{what} only reads this argument; `mut` is not needed"))
                            .help(format!("write just `{t}`"));
                        strip_marker(a)
                    }
                    Expr::Own(inner) if !matches!(inner.0, Expr::Call(..) | Expr::MethodCall { .. }) => {
                        let shown = match self.literal_kind(&inner.0) {
                            Some((_, lit)) => lit,
                            None => t.clone(),
                        };
                        self.err(&a.1, format!("{what} only reads this argument; it does not take ownership"))
                            .help(format!("write just `{shown}`"));
                        strip_marker(a)
                    }
                    _ => a.clone(),
                };
                // A field of a temporary value (`l.get(1).unwrap().name`, `(!a).text`): the
                // value lives until the end of the statement, so it is just read for the call.
                let ctx = match &a.0 {
                    Expr::Field { .. } if field_chain_root(&a.0).is_none() => Ctx::Read,
                    // `*TEXT.lock()`: the value inside a temporary wrapper, read in place.
                    Expr::Deref(_) if self.expr_place(&a.0).is_none() => Ctx::Read,
                    _ => Ctx::Bind,
                };
                self.str_arg = true;
                self.check_expr_expect(a, base, ctx);
                self.str_arg = false;
            }
            RefKind::None if p.base.amp().is_some() => {
                // `&mut i32 r`: a new borrow (`&mut x`) or one that exists (`r`), lent on.
                if is_mut_arg(&a.0) && !matches!(&a.0, Expr::MutOf(i) if matches!(i.0, Expr::Call(..) | Expr::MethodCall { .. })) {
                    let t = match &a.0 {
                        Expr::MutOf(i) => match &i.0 {
                            Expr::Deref(p) => format!("*{}", expr_text(&p.0).unwrap_or_else(|| "r".to_string())),
                            _ => t,
                        },
                        _ => t,
                    };
                    let mutable = p.base.amp().is_some_and(|x| x.1);
                    let of = strip_marker(a);
                    if self.expr_place(&of.0).is_some_and(|x| x.ty.base.amp().is_some()) {
                        self.err(&a.1, format!("{what} takes a borrow `{}`, and `{t}` is one already", p.base))
                            .help(format!("write just `{t}`"));
                        return Vec::new();
                    }
                    self.err(&a.1, format!("{what} takes a borrow `{}`, so the argument is written with `&`", p.base))
                        .help(format!("write `{}{t}`", if mutable { "&mut " } else { "&" }));
                    return Vec::new();
                }
                if let (Some((elem, mutable)), Some(at)) = (p.base.amp(), self.expr_place(&a.0).filter(|_| !matches!(a.0, Expr::Own(_)) && !self.is_this_ref(a, p.base))) {
                    if at.ty.base == elem && !elem.is_copy() && (mutable || !matches!(elem, Type::Slice(_))) {
                        // (a copied value gets the same hint from `check_expr_expect`)
                        self.err(&a.1, format!("{what} takes a borrow `{}`, so the argument is written with `&`", p.base))
                            .help(format!("write `{}{t}`", if mutable { "&mut " } else { "&" }));
                        return Vec::new();
                    }
                }
                self.check_expr_expect(a, base, Ctx::Own);
            }
            RefKind::None => {
                if is_mut_arg(&a.0) {
                    let help = if base.is_copy() {
                        let more = match base.base.ptr() {
                            Some(_) => format!("; a function that should point your `{t}` elsewhere takes `&mut {base}`, called with `&mut {t}`"),
                            None => String::new(),
                        };
                        format!("write just `{t}` – `{base}` is copied{more}")
                    } else {
                        format!("write `own {t}` to give it away, or `own {t}.copy()` for a copy")
                    };
                    self.err(&a.1, format!("{what} does not change this argument; `mut` is not allowed here"))
                        .help(help);
                    self.check_expr(&strip_marker(a), Some(base), Ctx::Read);
                    self.take_origins();
                    return Vec::new();
                }
                if !base.is_copy() && !matches!(a.0, Expr::Own(_)) {
                    if let Some(t) = &text {
                        let errors = self.errors.len();
                        self.check_expr(a, Some(base), Ctx::Read);
                        self.take_origins();
                        if self.errors.len() == errors {
                            self.err(&a.1, format!("{what} takes ownership of this argument"))
                                .label(format!("`{t}` would be given away here"))
                                .help(format!("write `own {t}` to give it away, or `own {t}.copy()` to keep yours"));
                        }
                        return Vec::new();
                    }
                }
                self.own_site(a);
                self.check_expr_expect(a, base, Ctx::Own);
                self.literal_own_check(a, "{}");
            }
        }
        self.take_origins()
    }

    /// Checks a call of a value of function type `ft`. `recv_origins` are the borrows
    /// made for `this`; they last for the call like those of the arguments.
    /// The argument `a` is for a parameter with `'static`: what it borrows must
    /// live for the whole program.
    fn check_static(&mut self, a: &Spanned<Expr>, p: Ty, origins: &[Origin], what: &str) {
        if !carries_borrow(p.base) {
            return;
        }
        let mut all = self.carried(a);
        // (Of a value only lent, it matters what is in it.)
        if !p.is_ref() || matches!(p.base, Type::Str | Type::Slice(_) | Type::Borrow(_) | Type::Ref(_)) {
            all.extend(origins.iter().cloned());
        }
        let closure = matches!(p.base, Type::Closure(_));
        let thing = if closure { "this closure" } else { "this value" };
        let msg = format!("{thing} may borrow only what lives for the whole program (`'static`), because {what} may keep it longer than this function runs");
        let keeps = matches!(p.base, Type::Closure(id) if crate::types::closure(id).captures.iter().all(|c| c.mode == crate::types::Capture::Value));
        let help = if closure && keeps {
            "the closure owns its variables, but one of them only borrows; copy the text into a `String` first (`s := own String::from(text);`)"
        } else if closure {
            "write `move` in front of the lambda, so that it takes over the variables it uses (`move void fn() => { ... }`)"
        } else {
            "give away a value that owns its data (a `String` instead of a `string`), or borrow a `static`"
        };
        for o in all {
            let (label, at) = match o {
                Origin::Local { target, .. } if self.vars[target].global == Some(GlobalKind::Static) => continue,
                Origin::Local { target, .. } if self.vars[target].global == Some(GlobalKind::Const) => continue,
                Origin::Local { reborrow: true, .. } => continue,
                Origin::Local { target, span, .. } => (format!("it borrows `{}`, which ends sooner", self.vars[target].name), Some(span)),
                Origin::Param(..) => ("it borrows what the caller lent to this function".to_string(), None),
                Origin::Temp(at) => ("it borrows a value that ends with this statement".to_string(), Some(at)),
            };
            let e = self.err(&a.1, msg);
            e.label(label);
            if let Some(at) = at.filter(|at| *at != a.1) {
                e.note(at, "borrowed here");
            }
            e.help(help);
            return;
        }
    }

    fn call_with(
        &mut self,
        ft: Ty,
        args: &[Spanned<Expr>],
        span: &Span,
        what: String,
        recv_origins: Vec<Origin>,
    ) -> (Ty, Vec<Origin>) {
        let effects = self.call_effects.take();
        let callee_carried = self.callee_carried.take().unwrap_or_default();
        let call_key = self.call_key.take();
        let tie = call_key.as_ref().and_then(|k| self.ties.get(k).cloned());
        // Of a method of a trait: the arguments whose contents may be in the result.
        let holds = call_key.as_ref().and_then(|k| self.trait_rets.get(k)).map_or(u64::MAX, |r| r.holds);
        let call_recv = self.call_recv.remove(&(span.start, span.end));
        let statics = self.static_args.remove(&(span.start, span.end));
        let deref_recv = self.deref_recv.remove(&(span.start, span.end));
        // Values lent for changing that may keep what the other arguments borrow:
        // the type, the variables they are in, the index of the argument.
        // Behind a borrow (`f(mut *r)`) the variable itself is not known.
        let mut changed: Vec<(Type, Vec<usize>, Option<usize>)> = Vec::new();
        let mut behind: HashSet<Option<usize>> = HashSet::default();
        if let Some((r, t, _, true)) = &call_recv {
            if carries_borrow(*t) {
                changed.push((*t, self.changed_roots(r, &recv_origins), None));
                if self.behind_ref(&r.0) {
                    behind.insert(None);
                }
            }
        }
        let id = match ft.base {
            Type::Func(id) => id,
            _ => {
                if !ft.is_unknown() {
                    let e = self.err(span, format!("this is not a function, it has type `{ft}`"));
                    e.label("cannot be called");
                    if matches!(ft.base, Type::Param(_)) {
                        e.help(format!("say how it can be called: `where {ft} : bool Fn(i32)` (also `FnMut`, `FnOnce`)"));
                    }
                }
                self.check_args_read(args);
                return unknown();
            }
        };
        let (params, ret) = fn_sig(id);
        let variadic = std::mem::take(&mut self.variadic_call);
        let unheld = self.unheld_args.remove(&(span.start, span.end)).unwrap_or_default();
        let free = self.free_args.remove(&(span.start, span.end)).unwrap_or_default();

        if variadic && args.len() > params.len() {
            self.check_variadic_args(&args[params.len()..]);
        } else if args.len() != params.len() {
            self.err(
                span,
                format!(
                    "{what} takes {} argument(s), but {} were given",
                    params.len(),
                    args.len()
                ),
            );
        }

        // Borrows made for `this` and the arguments last only for the call.
        let first_temp = self.next_loan;
        let two_phase = std::mem::take(&mut self.two_phase).then(|| recv_origins.clone());
        match &two_phase {
            // Only reserved until the arguments are evaluated: they may still read it.
            Some(o) => self.lend_temporarily(&Self::with_mutability(o.clone(), false)),
            None => self.lend_temporarily(&recv_origins),
        }
        let reserved = first_temp..self.next_loan;
        // What the result borrows, like Rust's lifetime elision: what `this`
        // borrows when the method borrows `this`, else what the only argument
        // that lends something borrows, else nothing (the function may then
        // return only text that lives for the whole program).
        let mut recv_lent = recv_origins;
        if let Some((r, t, _, _)) = &call_recv {
            if carries_borrow(*t) {
                // A copy of the receiver is not borrowed itself, only what it borrows.
                // Not so for one lent by a wrapper: `name.trim()` on a `String` borrows `name`.
                if t.is_copy() && !deref_recv && (*t == Type::Str || !ret.is_ref()) {
                    recv_lent.clear();
                }
                recv_lent.extend(self.carried(r));
            }
        }
        let mut arg_lent: Vec<Vec<Origin>> = Vec::new();
        let mut stored: Vec<(Type, Vec<Origin>, usize)> = Vec::new();
        for (i, (a, p)) in args.iter().zip(params.iter()).enumerate() {
            let origins = self.check_arg(a, *p, &what);
            if let Some((_, what)) = statics.as_ref().filter(|s| s.0.get(i) == Some(&true)) {
                self.check_static(a, *p, &origins, what);
            }
            if p.reference == RefKind::Mut && carries_borrow(p.base) && self.callable(p.base).is_none() {
                changed.push((p.base, self.changed_roots(a, &origins), Some(i)));
                if self.behind_ref(&strip_marker(a).0) {
                    behind.insert(Some(i));
                }
            } else if let Some((elem, _)) = p.base.amp().filter(|(e, m)| *m && carries_borrow(*e)) {
                // `put(&mut s, text)`: `s` may now hold what `text` borrows.
                let lent = self.carried(a);
                changed.push((elem, self.changed_roots(a, &lent), Some(i)));
                let kept = matches!(&a.0, Expr::AddrOf { inner, .. } if !self.behind_ref(&inner.0));
                if !kept {
                    behind.insert(Some(i));
                }
            } else if carries_borrow(p.base) {
                let mut lent = self.carried(a);
                if !p.is_ref() {
                    lent.extend(origins.iter().cloned());
                }
                stored.push((p.base, lent, i));
            }
            if p.is_ref() {
                self.lend_temporarily(&origins);
                let mut lent = origins;
                if carries_borrow(p.base) {
                    lent.extend(self.carried(a));
                }
                if lent.is_empty() && self.is_new_value(a) {
                    // `n := nameOf(Player { ... })`: the value ends with the statement.
                    lent.push(Origin::Temp(a.1.clone()));
                }
                arg_lent.push(lent);
            } else if carries_borrow(p.base) {
                let mut lent = origins;
                lent.extend(self.carried(a));
                self.lend_temporarily(&lent);
                arg_lent.push(lent);
            } else {
                arg_lent.push(Vec::new());
            }
        }
        if let Some(o) = two_phase {
            self.activate(reserved, &o);
        }
        // `list.push(own tok)`: `list` now also borrows what `tok` borrows
        // (like a Rust `Vec<Token<'a>>`, whose lifetime is shared by its values).
        for (t, roots, arg) in &changed {
            let mut stored: Vec<Origin> = stored
                .iter()
                .filter(|(part, _, i)| can_keep(*t, *part) && !(arg.is_none() && free.contains(i)))
                .flat_map(|(part, o, _)| self.marks_for(*part, o.clone()))
                .collect();
            // `mem::swap(mut a, mut b)`: each may get what the other one holds.
            for (t2, roots2, arg2) in &changed {
                if arg != arg2 && roots != roots2 && (holds_type(*t, *t2) || holds_type(*t2, *t)) {
                    let from = arg2.map(|i| &args[i]).or(call_recv.as_ref().map(|c| &c.0));
                    stored.extend(from.map(|e| self.carried(e)).unwrap_or_default());
                }
            }
            if !stored.is_empty() {
                let at = args.first().cloned().unwrap_or((Expr::Bool(true), span.clone()));
                let target = arg.map(|i| &args[i]).or(call_recv.as_ref().map(|c| &c.0));
                match target.filter(|_| behind.contains(arg)) {
                    Some(target) => {
                        let target = match &target.0 {
                            Expr::AddrOf { inner, .. } => (**inner).clone(),
                            _ => strip_marker(target),
                        };
                        self.store_through_ref(&target, stored, &at);
                    }
                    None => {
                        let stored = match target {
                            Some(e) => {
                                let e = strip_marker(e);
                                let e = if let Expr::AddrOf { inner, .. } = &e.0 { (**inner).clone() } else { e };
                                self.into_place(&e, stored)
                            }
                            None => self.unmarked(stored),
                        };
                        self.store_in(roots, stored, &at)
                    }
                }
            }
        }
        let mut arg_lent = arg_lent;
        arg_lent.push(callee_carried);
        let contents_only = self.content_results.remove(&(span.start, span.end));
        let own_kept = self.own_recv_kept.remove(&(span.start, span.end));
        let own_this_lends = self.own_recv_alone.remove(&(span.start, span.end));
        let result_origins = if let Some(tie) = tie {
            // Lifetimes written in the signature say what the result borrows.
            let mut out = Vec::new();
            if tie.this_contents {
                if let Some(kept) = own_kept {
                    out.extend(self.tied_this(&tie, kept));
                } else if let Some((r, _, _, _)) = &call_recv {
                    out.extend(self.tied_this(&tie, self.held_inside(r)));
                }
            } else if tie.shared & 1 != 0 {
                if let Some((r, _, _, _)) = call_recv.as_ref().filter(|r| carries_borrow(r.1)) {
                    out.extend(self.held(r));
                }
                out.extend(own_kept.unwrap_or_default());
            }
            for (i, (a, p)) in args.iter().zip(&params).enumerate() {
                if tie.shared & (1u64 << (i + 1).min(31)) != 0 && carries_borrow(p.base) && !unheld.contains(&i) {
                    out.extend(self.held(a));
                }
            }
            for (i, (lent, (a, p))) in arg_lent.into_iter().zip(args.iter().zip(&params)).enumerate() {
                out.extend(self.tied_arg(&tie, i, a, *p, lent));
            }
            if tie.mask & 1 != 0 {
                // `&'a this`
                out.extend(self.unmarked(recv_lent));
            }
            out
        } else if contents_only {
            let mut out = Vec::new();
            if let Some((r, _, _, _)) = call_recv.as_ref().filter(|r| carries_borrow(r.1)) {
                out.extend(self.held(r));
            }
            out.extend(own_kept.unwrap_or_default());
            for (i, (a, p)) in args.iter().zip(&params).enumerate() {
                if carries_borrow(p.base) && holds & (1u64 << (i + 1).min(31)) != 0 && !unheld.contains(&i) {
                    out.extend(self.held(a));
                }
            }
            out
        } else if call_recv.is_some() {
            self.unmarked(recv_lent)
        } else if let (Some(kept), true) = (&own_kept, own_this_lends) {
            // `own this` that borrows, like `this`: the result is tied to it alone.
            self.unmarked(kept.clone())
        } else {
            self.unmarked(own_kept.into_iter().flatten().chain(arg_lent.into_iter().flatten()).collect())
        };
        if !variadic {
            self.check_args_read(&args[params.len().min(args.len())..]);
        }
        if let Some(eff) = effects {
            self.check_global_loans(&eff, span, &what);
        }
        self.loans
            .retain(|l| !(l.holder.is_none() && l.id >= first_temp));

        if ret.is_ref() {
            let mutable = ret.reference == RefKind::Mut;
            (ret, Self::with_mutability(result_origins, mutable))
        } else {
            if !carries_borrow(ret.base) {
                // The arguments are not a part of it.
                self.call_carried.insert((span.start, span.end), Vec::new());
            } else {
                // `string fn first(string a)`: the text it gives borrows what `a` borrows.
                self.call_carried.insert((span.start, span.end), result_origins);
            }
            (ret, Vec::new())
        }
    }
}

// ----- global variables ----------------------------------------------------

/// Names a walk over function bodies needs to find the effects on globals.
struct EffectNames<'a> {
    globals: &'a HashMap<String, usize>,
    fns: &'a HashMap<String, Ty>,
    method_keys: &'a HashMap<String, Vec<String>>,
    mut_methods: &'a HashSet<String>,
}

/// Built-in methods; they touch only their receiver.
const PURE_BUILTIN_METHODS: [&str; 7] = ["copy", "toString", "or", "isOk", "isErr", "parse", "format"];

/// The global at the start of a place written as an expression (`g`, `g.x`, `g[i]`, `g[1..3]`).
fn expr_root(e: &Expr) -> Option<&str> {
    match e {
        Expr::Var(n) => Some(n),
        Expr::Field { base, .. } | Expr::Index { base, .. } => expr_root(&base.0),
        Expr::Slice { base, .. } => expr_root(&base.0),
        _ => None,
    }
}

impl EffectNames<'_> {
    fn global(&self, name: &str, eff: &mut Effects, write: bool) {
        if self.globals.contains_key(name) {
            if write {
                eff.writes.insert(name.to_string());
            } else {
                eff.reads.insert(name.to_string());
            }
        }
    }

    fn block(&self, b: &Block, eff: &mut Effects) {
        for s in b {
            self.stmt(&s.0, eff);
        }
    }

    fn place(&self, p: &Place, eff: &mut Effects) {
        self.global(&p.root.0, eff, true);
        for seg in &p.path {
            if let Seg::Index(i, _) = seg {
                self.expr(&i.0, eff);
            }
        }
    }

    fn stmt(&self, s: &Stmt, eff: &mut Effects) {
        match s {
            Stmt::Let { value, .. } | Stmt::LetTuple { value, .. } | Stmt::Const { value, .. } => self.expr(&value.0, eff),
            Stmt::Match { value, arms } => {
                self.expr(&value.0, eff);
                for a in arms {
                    self.block(&a.body, eff);
                }
            }
            Stmt::Asm { operands, .. } => {
                for o in operands {
                    match &o.place {
                        Some(p) => self.place(p, eff),
                        None => self.expr(&o.value.0, eff),
                    }
                }
            }
            Stmt::Assign { target, value } => {
                self.place(target, eff);
                self.expr(&value.0, eff);
            }
            Stmt::If { cond, then_block, else_block } => {
                self.expr(&cond.0, eff);
                self.block(then_block, eff);
                if let Some(b) = else_block {
                    self.block(b, eff);
                }
            }
            Stmt::While { cond, body } | Stmt::DoWhile { body, cond } => {
                self.expr(&cond.0, eff);
                self.block(body, eff);
            }
            Stmt::For { init, cond, step, body } => {
                for s in init.iter().chain(step) {
                    self.stmt(&s.0, eff);
                }
                if let Some(c) = cond {
                    self.expr(&c.0, eff);
                }
                self.block(body, eff);
            }
            Stmt::Foreach { mutable, iter, body, .. } => {
                match iter {
                    ForeachIter::Items(e) => {
                        self.expr(&e.0, eff);
                        if *mutable {
                            if let Some(r) = expr_root(&e.0) {
                                self.global(r, eff, true);
                            }
                        }
                    }
                    ForeachIter::Range { lo, hi, .. } => {
                        self.expr(&lo.0, eff);
                        self.expr(&hi.0, eff);
                    }
                }
                self.block(body, eff);
            }
            Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Value(e) => self.expr(&e.0, eff),
            Stmt::DerefAssign { target, value } => {
                self.expr(&target.0, eff);
                self.expr(&value.0, eff);
            }
            Stmt::Unsafe(body) | Stmt::Block(body) => self.block(body, eff),
            Stmt::ConstBlock(_) => {}
            Stmt::Uninit { .. } | Stmt::Func(_) | Stmt::Break | Stmt::Continue | Stmt::Return(None) => {}
        }
    }

    fn expr(&self, e: &Expr, eff: &mut Effects) {
        match e {
            Expr::Spread(_) => {}
            Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Char(_) | Expr::Str(_) | Expr::Bytes(_) | Expr::Dollar | Expr::Undefined | Expr::HasTrait(_) | Expr::Path { .. } | Expr::GenericFn { .. } => {}
            Expr::Var(n) => self.global(n, eff, false),
            Expr::Own(i) | Expr::MutOf(i) | Expr::Unary(_, i) | Expr::Try(i) => self.expr(&i.0, eff),
            Expr::Legacy { inner, .. } | Expr::Cast { inner, .. } => self.expr(&inner.0, eff),
            Expr::MutRef(p) => self.place(p, eff),
            Expr::IncDec { place, .. } => self.place(place, eff),
            Expr::Deref(i) | Expr::PtrCast { inner: i, .. } => self.expr(&i.0, eff),
            Expr::DerefIncDec { target, .. } => self.expr(&target.0, eff),
            Expr::AddrOf { mutable, inner, .. } => {
                self.expr(&inner.0, eff);
                if *mutable {
                    if let Some(r) = expr_root(&inner.0) {
                        self.global(r, eff, true);
                    }
                }
            }
            Expr::Binary(l, _, r) => {
                self.expr(&l.0, eff);
                self.expr(&r.0, eff);
            }
            Expr::Tuple(items) | Expr::Array(items) => {
                for i in items {
                    self.expr(&i.0, eff);
                }
            }
            Expr::Match { value, arms } => {
                self.expr(&value.0, eff);
                arms.iter().for_each(|a| self.block(&a.body, eff));
            }
            Expr::Ternary(a, b, c) => {
                self.expr(&a.0, eff);
                self.expr(&b.0, eff);
                self.expr(&c.0, eff);
            }
            Expr::Call(callee, args) => {
                match &callee.0 {
                    Expr::Var(n) if n == "panic" => eff.io = true,
                    Expr::Var(n) if n == "Ok" || n == "Err" => {}
                    Expr::Var(n) if self.fns.contains_key(n) && !self.globals.contains_key(n) => {
                        eff.calls.insert(n.clone());
                    }
                    Expr::GenericFn { name, .. } => {
                        eff.calls.insert(name.0.clone());
                    }
                    Expr::Path { ty, name, .. } => {
                        eff.calls.insert(format!("{}::{}", ty.0, name.0));
                    }
                    other => {
                        // A function value: it may do anything.
                        self.expr(other, eff);
                        eff.unknown = true;
                    }
                }
                for a in args {
                    self.expr(&a.0, eff);
                }
            }
            Expr::Lambda(f) => self.block(&f.body, eff),
            Expr::ArrayRepeat { value, counts } => {
                self.expr(&value.0, eff);
                for c in counts {
                    self.expr(&c.0, eff);
                }
            }
            Expr::Index { base, index } => {
                self.expr(&base.0, eff);
                self.expr(&index.0, eff);
            }
            Expr::Slice { base, lo, hi, mutable, .. } => {
                self.expr(&base.0, eff);
                self.expr(&lo.0, eff);
                self.expr(&hi.0, eff);
                if *mutable {
                    if let Some(r) = expr_root(&base.0) {
                        self.global(r, eff, true);
                    }
                }
            }
            Expr::StructLit { fields, .. } => {
                for (_, v) in fields {
                    self.expr(&v.0, eff);
                }
            }
            Expr::Field { base, .. } => self.expr(&base.0, eff),
            Expr::MethodCall { recv, method, args, .. } => {
                let type_fn = matches!(&recv.0, Expr::Var(t) if Type::from_name(t).is_some());
                if !type_fn {
                    self.expr(&recv.0, eff);
                }
                match self.method_keys.get(&method.0) {
                    Some(keys) => {
                        eff.calls.extend(keys.iter().cloned());
                        if self.mut_methods.contains(&method.0) {
                            if let Some(r) = expr_root(&recv.0) {
                                self.global(r, eff, true);
                            }
                        }
                    }
                    // A field holding a function value.
                    None if !PURE_BUILTIN_METHODS.contains(&method.0.as_str()) && !type_fn => eff.unknown = true,
                    None => {}
                }
                for a in args {
                    self.expr(&a.0, eff);
                }
            }
            Expr::Variant { ty, variant, args, .. } => match args {
                VariantArgs::None => {}
                VariantArgs::Tuple(items, _) => {
                    // `Shape::unit()` – a function of an enum.
                    let key = format!("{}::{}", ty.0, variant.0);
                    if self.fns.contains_key(&key) {
                        eff.calls.insert(key);
                    }
                    for i in items {
                        self.expr(&i.0, eff);
                    }
                }
                VariantArgs::Named(fields) => {
                    for (_, v) in fields {
                        self.expr(&v.0, eff);
                    }
                }
            },
        }
    }
}

impl Checker<'_> {
    /// Starts a fresh scope that holds only the global variables (and a new
    /// scope for the function's own variables on top of it).
    fn enter_globals(&mut self) {
        self.scopes = vec![HashMap::default()];
        self.vars.clear();
        self.lasting_consts.clear();
        self.states.clear();
        self.loans.clear();
        for g in &self.globals {
            let id = self.vars.len();
            self.vars.push(Var {
                name: g.name.clone(),
                ty: g.ty,
                mutable: g.kind == GlobalKind::Mut,
                decl: g.decl.clone(),
                param: None,
                from_param: false,
                param_bits: 0,
                param_marks: Vec::new(),
                for_init: false,
                loop_var: false,
                global: Some(g.kind),
                deferred: false,
                lit: false,
            });
            self.states.push(VarState::Ok);
            self.scopes[0].insert(g.name.clone(), id);
        }
        self.scopes.push(HashMap::default());
    }

    /// Checks the names and types of all globals.
    fn declare_globals(&mut self, program: &Program) {
        for g in &program.globals {
            let (name, span) = &g.name;
            if let Some((s, msg, help)) = &g.bad {
                self.err(s, msg.clone()).help(help.clone());
            }
            if Type::from_name(name).is_some() {
                self.err(span, format!("`{name}` is a built-in type and cannot be used as a variable name"))
                    .help("use a different name for the global");
            } else if let Some(kind) = self.type_kind(name) {
                self.err(span, format!("`{name}` is the name of {kind} and cannot be used as a variable name"))
                    .help("use a different name for the global");
            } else if name == "panic" || name == "Ok" || name == "Err" || self.fn_types.contains_key(name) {
                self.err(span, format!("`{name}` is already the name of a function"))
                    .help("use a different name for the global");
            } else if let Some(&first) = self.global_ids.get(name) {
                let first = self.globals[first].decl.clone();
                self.err(span, format!("global `{name}` is already declared"))
                    .note(first, "first declared here")
                    .help("use a different name");
                continue;
            }
            let ty = match &g.ty {
                None => {
                    self.err(span, format!("global `{name}` needs a type"))
                        .label("`:=` only works inside functions")
                        .help(format!("write the type, e.g. `i32 {name} = ...;`"));
                    Ty::unknown()
                }
                Some(t) => match self.resolve_type(t, false, false) {
                    None => Ty::unknown(),
                    Some(ty) if matches!(ty.base, Type::Slice(_)) && g.kind == GlobalKind::Mut => {
                        self.err(&t.1, format!("a `static mut` cannot be a slice `{}` (yet)", ty.base))
                            .label("a slice only borrows an array")
                            .help("give the array a length, e.g. `i32[4]`");
                        Ty::unknown()
                    }
                    Some(ty) => ty,
                },
            };
            if g.kind == GlobalKind::Const && !ty.is_unknown() && self.has_interior_mut(ty.base) {
                let t = g.ty.as_ref().map(|t| t.0.to_string()).unwrap_or_default();
                self.err(span, format!("`{name}` cannot be a `const`: a `{t}` changes while the program runs"))
                    .label("every use of a `const` would get its own new copy")
                    .help(format!("declare it as `static {t} {name} = ...;`: a `static` exists once and its methods change it safely"));
            }
            if g.kind == GlobalKind::Static && !crate::types::implements(ty.base, crate::types::SYNC) {
                self.lacks_auto_err(ty.base, crate::types::SYNC, span, format!("the `static` `{name}` needs"));
            }
            if g.value.is_none() && g.bad.is_none() {
                let t = g.ty.as_ref().map(|t| t.0.to_string()).unwrap_or("T".to_string());
                let sample = if ty.is_unknown() { "...".to_string() } else { sample_value(ty.base) };
                let kw = match g.kind {
                    GlobalKind::Const => "const",
                    GlobalKind::Static => "static",
                    GlobalKind::Mut => "static mut",
                };
                self.err(span, format!("global `{name}` needs a value"))
                    .help(format!(
                        "a global gets its value when the program is compiled: `{kw} {t} {name} = {sample};`; a value computed while the program runs belongs in a variable in `main`"
                    ));
            }
            let id = self.globals.len();
            self.global_ids.insert(name.clone(), id);
            self.globals.push(GlobalInfo {
                name: name.clone(),
                kind: g.kind,
                ty,
                decl: span.clone(),
            });
        }
    }

    /// Finds what every function does with globals (directly and through the
    /// functions it calls).
    fn collect_effects(&mut self, program: &Program) {
        for imp in &program.impls {
            for m in &imp.methods {
                let key = format!("{}::{}", imp.target.0, m.func.name.0);
                self.method_keys.entry(m.func.name.0.clone()).or_default().push(key);
                if matches!(m.receiver, Some((Mode::Mut | Mode::Own, _))) {
                    self.mut_methods.insert(m.func.name.0.clone());
                }
            }
        }
        // Default bodies of trait methods, and the types that use them.
        for t in &program.traits {
            for m in t.methods.iter().filter(|m| m.has_body) {
                if matches!(m.receiver, Some((Mode::Mut | Mode::Own, _))) {
                    self.mut_methods.insert(m.func.name.0.clone());
                }
            }
        }
        for (method, _) in &self.default_methods {
            let name = crate::ast::split_method(method).map(|p| p.1).unwrap_or_default().to_string();
            self.method_keys.entry(name).or_default().push(method.clone());
        }
        let names = EffectNames {
            globals: &self.global_ids,
            fns: &self.fn_types,
            method_keys: &self.method_keys,
            mut_methods: &self.mut_methods,
        };
        for f in program.funcs.iter().filter(|f| f.is_const) {
            self.const_fns.insert(f.name.0.clone());
        }
        for imp in &program.impls {
            for m in imp.methods.iter().filter(|m| m.func.is_const) {
                self.const_fns.insert(format!("{}::{}", imp.target.0, m.func.name.0));
            }
        }
        let mut direct: HashMap<String, Effects> = HashMap::default();
        for f in &program.funcs {
            let mut eff = Effects::default();
            names.block(&f.checks, &mut eff);
            names.block(&f.body, &mut eff);
            direct.insert(f.name.0.clone(), eff);
        }
        for imp in &program.impls {
            for m in &imp.methods {
                let mut eff = Effects::default();
                names.block(&m.func.checks, &mut eff);
                names.block(&m.func.body, &mut eff);
                direct.insert(format!("{}::{}", imp.target.0, m.func.name.0), eff);
            }
        }
        for t in &program.traits {
            for m in t.methods.iter().filter(|m| m.has_body) {
                let mut eff = Effects::default();
                names.block(&m.func.body, &mut eff);
                direct.insert(format!("{}::{}", t.name.0, m.func.name.0), eff);
            }
        }
        for (method, default) in &self.default_methods {
            let mut eff = Effects::default();
            eff.calls.insert(default.clone());
            direct.insert(method.clone(), eff);
        }
        // Pass the effects of each function to those that call it, until nothing changes.
        let mut total = direct;
        let mut callers: HashMap<String, Vec<String>> = HashMap::default();
        for (k, eff) in &total {
            for c in eff.calls.iter().filter(|c| total.contains_key(*c)) {
                callers.entry(c.clone()).or_default().push(k.clone());
            }
        }
        let mut todo: Vec<String> = total.keys().cloned().collect();
        while let Some(k) = todo.pop() {
            let from = &total[&k];
            if from.reads.is_empty() && from.writes.is_empty() && !from.unknown && !from.io {
                continue;
            }
            let (reads, writes, unknown, io) = (from.reads.clone(), from.writes.clone(), from.unknown, from.io);
            for c in callers.get(&k).into_iter().flatten() {
                let Some(to) = total.get_mut(c) else { continue };
                let before = (to.reads.len(), to.writes.len(), to.unknown, to.io);
                to.reads.extend(reads.iter().cloned());
                to.writes.extend(writes.iter().cloned());
                to.unknown |= unknown;
                to.io |= io;
                if before != (to.reads.len(), to.writes.len(), to.unknown, to.io) {
                    todo.push(c.clone());
                }
            }
        }
        self.effects = total;
    }

    /// Effects of an expression, with those of the functions it calls.
    fn expr_effects(&self, e: &Expr) -> Effects {
        let names = EffectNames {
            globals: &self.global_ids,
            fns: &self.fn_types,
            method_keys: &self.method_keys,
            mut_methods: &self.mut_methods,
        };
        let mut eff = Effects::default();
        names.expr(e, &mut eff);
        for c in eff.calls.clone() {
            if let Some(other) = self.effects.get(&c) {
                eff.reads.extend(other.reads.iter().cloned());
                eff.writes.extend(other.writes.iter().cloned());
                eff.unknown |= other.unknown;
                eff.io |= other.io;
            }
        }
        eff
    }

    /// In code that runs when compiling, only `const fn` functions may be called.
    /// `key` is the called function (as in `effects`), `None` for a function value.
    fn const_call(&mut self, key: Option<&str>, span: &Span, what: &str) {
        let Some(ctx) = self.const_ctx else { return };
        match key {
            // (the value of a constant is checked where it is declared)
            Some(k) if self.effects.contains_key(k) && !self.const_fns.contains(k) && !crate::assoc_consts::is_const_name(k) => {
                let short = k.rsplit("::").next().unwrap_or(k);
                self.err(span, format!("{what} is not a `const fn`, so it cannot be called in {ctx}"))
                    .label("called here")
                    .help(format!("if `{short}` only computes a value, mark it `const`: `const ... fn {short}(...)`"));
            }
            Some(_) => {}
            None => {
                self.err(span, format!("a function value cannot be called in {ctx}"))
                    .help("call a `const fn` by its name");
            }
        }
    }

    /// In code that runs when compiling, a `static mut` global cannot be used;
    /// elsewhere it can be used only inside `unsafe { }`.
    fn const_global_use(&mut self, id: usize, span: &Span) {
        if self.vars[id].global == Some(GlobalKind::Mut)
            && self.const_ctx.is_none()
            && self.unsafe_depth == 0
            && !self.errors.iter().any(|d| d.span.start < span.end && span.start < d.span.end && d.msg.contains("can be used only inside `unsafe"))
        {
            let name = self.vars[id].name.clone();
            let decl = self.vars[id].decl.clone();
            self.err(span, format!("`{name}` is a `static mut`, so it can be used only inside `unsafe {{ }}`"))
                .label("used here")
                .note(decl, "declared here")
                .help(format!(
                    "every function (and later every thread) can change `{name}` at any time; write `unsafe {{ ... }}` around the code that uses it to show that you have checked it"
                ));
        }
        let Some(ctx) = self.const_ctx else { return };
        if self.vars[id].global == Some(GlobalKind::Mut) {
            let name = self.vars[id].name.clone();
            let decl = self.vars[id].decl.clone();
            self.err(span, format!("`{name}` is a `static mut`, so it cannot be used in {ctx}"))
                .note(decl, "declared here")
                .help("its value can change while the program runs; use a `const` or a `static` without `mut`");
        }
    }

    /// `const i32 N = 4;` inside a function.
    fn check_local_const(&mut self, ty: &Spanned<TypeExpr>, name: &Spanned<String>, value: &Spanned<Expr>) {
        if matches!(&ty.0, TypeExpr::Named { name, .. } if name == const_lens::ANY_NUMBER) {
            return self.check_length_value(value);
        }
        let t = self.resolve_type(ty, false, false);
        let prev = self.const_ctx.replace("the value of a `const`");
        match t {
            Some(t) => {
                self.check_const_expr(value, t.base);
            }
            None => {
                self.check_expr(value, None, Ctx::Read);
            }
        }
        self.const_ctx = prev;
        self.take_origins();
        let lasting = t.is_some_and(|t| matches!(t.base, Type::Slice(_)) && self.lend_for_ever(value, t.base, true));
        let mut deps = Vec::new();
        let mut problem = None;
        self.const_walk(value, &mut deps, &mut problem);
        if let Some((span, label, extra)) = problem {
            let mut d = Diag::new(span, format!("the value of `{}` must be known when the program is compiled", name.0));
            d.label(label);
            if !extra.is_empty() {
                d.help(extra);
            }
            d.help(format!("for a value computed while the program runs, write `{} {} = ...;` without `const`", ty.0, name.0));
            self.errors.push(d);
        }
        let int = t.filter(|t| t.base.is_int()).and_then(|_| self.const_int_expr(&value.0));
        if let (Some(t), Some(v)) = (t, int) {
            if !fits(v, t.base) {
                self.err(&value.1, format!("the value {v} does not fit into `{}`", t.base));
            }
        }
        // (before the declaration: the names in the value are the older ones)
        let used = t.and_then(|t| self.keepable_const(value, t.base).map(|used| (t.base, used)));
        let decl = self.local_const(ty, name, value);
        let id = self.declare(name, t.map(|t| Ty::value(t.base)).unwrap_or(Ty::unknown()), false);
        self.vars[id].global = Some(GlobalKind::Const);
        self.local_const_decls.insert(id, decl);
        if lasting {
            self.lasting_consts.insert(id);
        }
        if let Some((t, used)) = used {
            self.local_consts.insert(id, ((name.1.start, name.1.end), t, used));
        }
        self.local_const_ints.insert(id, int);
    }

    /// Checks the starting values of all globals; returns the order in which
    /// the interpreter computes them.
    fn check_globals(&mut self, program: &Program) -> Vec<usize> {
        self.live.clear();
        self.ret_ty = Ty::value(Type::Void);
        // Globals that `g` needs to be computed first.
        let mut deps: Vec<Vec<usize>> = vec![Vec::new(); program.globals.len()];
        for (i, g) in program.globals.iter().enumerate() {
            let Some(value) = &g.value else { continue };
            if self.global_ids.get(&g.name.0) != Some(&i) {
                continue; // a duplicate, already reported
            }
            self.enter_globals();
            let ty = self.globals[i].ty;
            self.const_ctx = Some(match g.kind {
                GlobalKind::Const => "the value of a `const`",
                _ => "the value of a `static`",
            });
            if ty.is_unknown() {
                self.check_expr(value, None, Ctx::Read);
            } else {
                // The value of a constant of a type may stand in several globals
                // (`Square::BYTES`, `Circle::BYTES`): each has its own type arguments.
                let made = program.consts.made.contains(&g.name.0);
                let outer = if made { std::mem::take(&mut self.generic_args) } else { HashMap::default() };
                self.check_const_expr(value, ty.base);
                if made {
                    let own = std::mem::replace(&mut self.generic_args, outer);
                    self.global_args.insert(g.name.0.clone(), own);
                }
            }
            self.const_ctx = None;
            self.take_origins();
            if !self.lend_for_ever(value, ty.base, false) {
                self.err(&value.1, format!("the global slice `{}` cannot borrow this new value (yet)", g.name.0))
                    .help("declare the array as a `static` with a length and use its name here");
            }
            deps[i] = self.compile_time_value(g, value);
            if let (Some(t), Some(v)) = (self.globals[i].ty.base.is_int().then_some(self.globals[i].ty.base), self.const_value(&g.name.0)) {
                if !fits(v, t) {
                    self.err(&value.1, format!("the value {v} does not fit into `{t}`"))
                        .help(format!("`{t}` holds numbers from {} to {}", if t.is_signed_int() { t.signed_bounds().0 } else { 0 }, if t.is_signed_int() { t.signed_bounds().1 as u128 } else { t.unsigned_max() }));
                }
            }
        }

        // Compile-time values first, each after the ones it needs.
        let mut order = Vec::new();
        let mut state = vec![0u8; program.globals.len()]; // 0 new, 1 in progress, 2 done
        fn visit(c: &mut Checker, program: &Program, deps: &[Vec<usize>], state: &mut [u8], order: &mut Vec<usize>, i: usize, path: &mut Vec<usize>) {
            match state[i] {
                2 => return,
                1 => {
                    let start = path.iter().position(|&p| p == i).unwrap_or(0);
                    let names: Vec<String> = path[start..].iter().chain([&i]).map(|&p| format!("`{}`", program.globals[p].name.0)).collect();
                    let g = &program.globals[i];
                    c.err(&g.name.1, format!("the value of `{}` depends on itself", g.name.0))
                        .label(names.join(" needs "))
                        .help("compute it from other values");
                    return;
                }
                _ => {}
            }
            state[i] = 1;
            path.push(i);
            for &d in &deps[i] {
                visit(c, program, deps, state, order, d, path);
            }
            path.pop();
            state[i] = 2;
            order.push(i);
        }
        for (i, g) in program.globals.iter().enumerate() {
            if g.value.is_some() {
                visit(self, program, &deps, &mut state, &mut order, i, &mut Vec::new());
            }
        }
        order
    }

    /// The value of a `const` or a `static` of type `t`: its own, but a slice only borrows.
    fn check_const_expr(&mut self, value: &Spanned<Expr>, t: Type) {
        let outer = std::mem::replace(&mut self.global_value, true);
        match t {
            Type::Slice(_) => self.check_expr_expect(value, Ty { base: t, reference: RefKind::Shared }, Ctx::Bind),
            _ => self.check_expr_expect(value, Ty::value(t), Ctx::Own),
        };
        self.global_value = outer;
        let origins = self.take_origins();
        if let Some(Origin::Temp(at)) = origins.into_iter().chain(self.carried(value)).find(|o| matches!(o, Origin::Temp(_))) {
            self.err(&value.1, "the value of a global cannot borrow this new value (yet)")
                .note(at, "it ends before the program does")
                .help("declare the value as a `static` and borrow that: `&NAME`");
        }
    }

    /// Whether the slice in the global or `const` `id` borrows something that lives as
    /// long as the program.
    fn lasting(&self, id: usize) -> bool {
        self.is_top_level(id) || self.lasting_consts.contains(&id)
    }

    fn is_top_level(&self, id: usize) -> bool {
        self.vars[id].global.is_some() && self.scopes[0].get(&self.vars[id].name) == Some(&id)
    }

    /// `const u8[] A = [1, 2, 3];`: the slice of a `const` or a `static` borrows an array,
    /// so a new array is stored once for the whole program (Rust's constant promotion),
    /// put in by `lower`. An array that is a global already is borrowed as it is.
    /// The answer is whether the slice lives as long as the program.
    fn lend_for_ever(&mut self, value: &Spanned<Expr>, t: Type, local: bool) -> bool {
        let Type::Slice(id) = t else { return true };
        if let Some(p) = expr_to_place(value) {
            let Some(root) = self.lookup(&p.root.0) else { return true };
            if self.is_top_level(root) || self.lasting_consts.contains(&root) {
                return true;
            }
        }
        match &value.0 {
            // (`&[1, 2]` is stored for the whole program by `amp_temp`)
            Expr::AddrOf { inner, .. } | Expr::Deref(inner) if expr_to_place(inner).is_some() => return self.lend_for_ever(inner, t, local),
            Expr::AddrOf { inner, .. } => return matches!(self.op_uses.get(&(inner.1.start, inner.1.end)), Some(OpUse::Promote(_))),
            Expr::Ternary(_, a, b) => return self.lend_for_ever(a, t, local) & self.lend_for_ever(b, t, local),
            Expr::Match { arms, .. } => {
                let values: Vec<_> = arms.iter().filter_map(|a| if let Some((Stmt::Value(v), _)) = a.body.last() { Some(v) } else { None }).collect();
                return values.into_iter().fold(true, |all, v| self.lend_for_ever(v, t, local) & all);
            }
            Expr::Slice { base, .. } => return expr_to_place(base).and_then(|p| self.lookup(&p.root.0)).is_some_and(|id| self.is_top_level(id)),
            _ => {}
        }
        let quiet = std::mem::replace(&mut self.peek_quiet, true);
        let found = self.peek_type_in(value, Ctx::Read).base;
        self.peek_quiet = quiet;
        let len = match (&value.0, found) {
            (Expr::Array(items), _) => items.len(),
            (_, Type::Array(a)) => array_info(a).1,
            // What a function gives back may be a new array it was called with.
            _ => return false,
        };
        let array = intern_array(crate::types::slice_elem(id), len);
        if !self.keep_for_ever(value, array, local) {
            return false;
        }
        self.op_uses.insert((value.1.start, value.1.end), OpUse::Promote(array));
        true
    }

    /// Checks that the value of a `const`, a `static` or a `static mut`
    /// global can be computed while compiling. Returns the globals it needs.
    fn compile_time_value(&mut self, g: &GlobalDecl, value: &Spanned<Expr>) -> Vec<usize> {
        let mut deps = Vec::new();
        let mut problem: Option<(Span, String, String)> = None;
        self.const_walk(value, &mut deps, &mut problem);
        if let Some((span, label, extra)) = problem {
            let name = &g.name.0;
            let help = "a global gets its value when the program is compiled; a value computed while the program runs belongs in a variable in `main`".to_string();
            let mut d = Diag::new(span, format!("the starting value of `{name}` must be known when the program is compiled"));
            d.label(label);
            if !extra.is_empty() {
                d.help(extra);
            }
            d.help(help);
            self.errors.push(d);
        }
        deps.sort();
        deps.dedup();
        deps
    }

    /// Walks an expression that must be computable while compiling; the first
    /// problem found is stored in `problem` (span, label, extra help).
    fn const_walk(&self, e: &Spanned<Expr>, deps: &mut Vec<usize>, problem: &mut Option<(Span, String, String)>) {
        if problem.is_some() {
            return;
        }
        let mk = |label: String, extra: &str| Some((e.1.clone(), label, extra.to_string()));
        // Adds the effects of called functions; returns false (with a problem) if one cannot run now.
        // (Whether the called function is a `const fn` is checked by `const_call`.)
        let call_ok = |c: &Checker, eff: Effects, _what: String, deps: &mut Vec<usize>, _problem: &mut Option<(Span, String, String)>| {
            for r in &eff.reads {
                if let Some(&j) = c.global_ids.get(r) {
                    deps.push(j);
                }
            }
        };
        match &e.0 {
            Expr::Spread(_) => {}
            Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Char(_) | Expr::Str(_) | Expr::Bytes(_) | Expr::Dollar | Expr::Undefined | Expr::HasTrait(_) | Expr::Legacy { .. } | Expr::Path { .. } | Expr::GenericFn { .. } => {}
            Expr::Var(n) => match self.global_ids.get(n) {
                Some(&j) => match self.globals[j].kind {
                    GlobalKind::Static | GlobalKind::Const => deps.push(j),
                    GlobalKind::Mut => {} // reported by `const_global_use`
                },
                None => match self.lookup(n) {
                    Some(id) if self.vars[id].global == Some(GlobalKind::Const) => {}
                    Some(_) => {
                        *problem = mk(
                            format!("`{n}` is a variable, its value is known only while the program runs"),
                            "only numbers, `const`s, `static`s and `const fn` calls can be used here",
                        )
                    }
                    None => {} // a function as a value, or an error reported already
                },
            },
            Expr::Own(i) | Expr::Unary(_, i) => self.const_walk(i, deps, problem),
            Expr::Cast { inner, .. } => self.const_walk(inner, deps, problem),
            Expr::Binary(l, _, r) => {
                self.const_walk(l, deps, problem);
                self.const_walk(r, deps, problem);
            }
            Expr::Tuple(items) | Expr::Array(items) => {
                for i in items {
                    self.const_walk(i, deps, problem);
                }
            }
            Expr::Match { value, arms } => {
                self.const_walk(value, deps, problem);
                for a in arms {
                    match &a.body[..] {
                        [(Stmt::Value(v), _)] => self.const_walk(v, deps, problem),
                        _ if problem.is_none() => *problem = mk("an arm with statements cannot be used in the value of a global".to_string(), "write only a value in every arm, or compute the value in a `const fn`"),
                        _ => {}
                    }
                }
            }
            Expr::Ternary(a, b, c) => {
                self.const_walk(a, deps, problem);
                self.const_walk(b, deps, problem);
                self.const_walk(c, deps, problem);
            }
            Expr::ArrayRepeat { value, counts } => {
                self.const_walk(value, deps, problem);
                for c in counts {
                    self.const_walk(c, deps, problem);
                }
            }
            Expr::Index { base, index } => {
                self.const_walk(base, deps, problem);
                self.const_walk(index, deps, problem);
            }
            Expr::Slice { base, lo, hi, .. } => {
                self.const_walk(base, deps, problem);
                self.const_walk(lo, deps, problem);
                self.const_walk(hi, deps, problem);
            }
            Expr::StructLit { fields, .. } => {
                for (_, v) in fields {
                    self.const_walk(v, deps, problem);
                }
            }
            Expr::Field { base, .. } => self.const_walk(base, deps, problem),
            Expr::Variant { ty, variant, args, .. } => match args {
                VariantArgs::None => {}
                VariantArgs::Tuple(items, _) => {
                    for i in items {
                        self.const_walk(i, deps, problem);
                    }
                    let key = format!("{}::{}", ty.0, variant.0);
                    if problem.is_none() && self.fn_types.contains_key(&key) {
                        let eff = self.effects.get(&key).cloned().unwrap_or_default();
                        call_ok(self, eff, format!("`{}::{}`", ty.0, variant.0), deps, problem);
                    }
                }
                VariantArgs::Named(fields) => {
                    for (_, v) in fields {
                        self.const_walk(v, deps, problem);
                    }
                }
            },
            Expr::Call(callee, args) => {
                for a in args {
                    self.const_walk(a, deps, problem);
                }
                if problem.is_some() {
                    return;
                }
                match &callee.0 {
                    Expr::Var(n) if n == "panic" => *problem = mk("`panic` cannot happen while compiling".to_string(), ""),
                    Expr::Var(n) if n == "Ok" || n == "Err" => {}
                    Expr::Var(n) if self.fn_types.contains_key(n) && !self.global_ids.contains_key(n) => {
                        let eff = self.effects.get(n).cloned().unwrap_or_default();
                        call_ok(self, eff, format!("`{n}`"), deps, problem);
                    }
                    Expr::Path { ty, name, .. } => {
                        let eff = self.effects.get(&format!("{}::{}", ty.0, name.0)).cloned().unwrap_or_default();
                        call_ok(self, eff, format!("`{}::{}`", ty.0, name.0), deps, problem);
                    }
                    Expr::GenericFn { name, .. } => {
                        let eff = self.effects.get(&name.0).cloned().unwrap_or_default();
                        call_ok(self, eff, format!("`{}`", name.0), deps, problem);
                    }
                    _ => *problem = mk("a function value cannot be called while compiling".to_string(), "call the function by its name"),
                }
            }
            Expr::MethodCall { recv, method, args, .. } => {
                if !matches!(&recv.0, Expr::Var(t) if Type::from_name(t).is_some()) {
                    self.const_walk(recv, deps, problem);
                }
                for a in args {
                    self.const_walk(a, deps, problem);
                }
                if problem.is_some() {
                    return;
                }
                let eff = self.expr_effects(&Expr::MethodCall {
                    recv: Box::new((Expr::Int("0".to_string()), recv.1.clone())),
                    method: method.clone(),
                    targs: Vec::new(),
                    args: Vec::new(),
                    path: false,
                    of: None,
                });
                call_ok(self, eff, format!("`{}`", method.0), deps, problem);
            }
            Expr::Lambda(_) => *problem = mk("a lambda cannot be the value of a global (yet)".to_string(), "write a named function and use its name"),
            Expr::Try(_) => *problem = mk("`try` can only be used inside a function".to_string(), "handle the `Result` with `.or(default)`"),
            Expr::MutRef(_) | Expr::MutOf(_) | Expr::IncDec { .. } => *problem = mk("nothing can be changed or lent here".to_string(), ""),
            Expr::AddrOf { mutable: false, raw: false, inner } | Expr::Deref(inner) => self.const_walk(inner, deps, problem),
            Expr::AddrOf { .. } | Expr::DerefIncDec { .. } => {
                *problem = mk("pointers to variables cannot be global values (yet)".to_string(), "set the pointer inside a function")
            }
            Expr::PtrCast { inner, .. } => self.const_walk(inner, deps, problem),
        }
    }

    /// The value of an integer constant (`i32 MAX = 100;`), if it can be computed
    /// from numbers and other integer constants.
    fn const_value(&mut self, name: &str) -> Option<i128> {
        if let Some(id) = self.lookup(name) {
            if !self.global_ids.contains_key(name) {
                return if self.vars[id].global == Some(GlobalKind::Const) {
                    self.local_const_ints.get(&id).copied().flatten()
                } else {
                    None
                };
            }
        }
        if let Some(v) = self.const_ints.get(name) {
            return *v;
        }
        if self.const_stack.iter().any(|n| n == name) {
            return None;
        }
        let decl = self.global_decls.get(name)?.clone();
        if decl.kind != GlobalKind::Const {
            return None;
        }
        let is_int = matches!(&decl.ty, Some((TypeExpr::Named { name, .. }, _)) if Type::from_name(name).is_some_and(|t| t.is_int()));
        let v = if is_int {
            self.const_stack.push(name.to_string());
            let v = decl.value.as_ref().and_then(|v| self.const_int_expr(&v.0));
            self.const_stack.pop();
            v
        } else {
            None
        };
        self.const_ints.insert(name.to_string(), v);
        v
    }

    /// The value of a whole-number expression known while compiling: numbers,
    /// integer constants, `+ - * / %`, casts.
    fn const_int_expr(&mut self, e: &Expr) -> Option<i128> {
        match e {
            Expr::Var(n) => self.const_value(n),
            Expr::Unary(UnOp::Neg, i) => self.const_int_expr(&i.0).map(|v| -v),
            Expr::Cast { ty, inner } => {
                let t = Type::from_name(&ty.0).filter(|t| t.is_int())?;
                self.const_int_expr(&inner.0).filter(|v| fits(*v, t))
            }
            Expr::Binary(l, op, r) => {
                let (a, b) = (self.const_int_expr(&l.0)?, self.const_int_expr(&r.0)?);
                match op {
                    BinOp::Add => a.checked_add(b),
                    BinOp::Sub => a.checked_sub(b),
                    BinOp::Mul => a.checked_mul(b),
                    BinOp::Div if b != 0 => a.checked_div(b),
                    BinOp::Rem if b != 0 => a.checked_rem(b),
                    _ => None,
                }
            }
            _ => const_int(e),
        }
    }

    /// The length of an array written as a name: `i32[MAX]`.
    fn const_len(&mut self, name: &str, span: &Span) -> Length {
        if let Some(id) = self.lookup(name) {
            if !self.global_ids.contains_key(name) && self.vars[id].global != Some(GlobalKind::Const) {
                let decl = self.vars[id].decl.clone();
                self.err(span, format!("the length of an array must be known when the program is compiled, but `{name}` is a variable"))
                    .note(decl, "declared here")
                    .help(format!("declare it as a `const`: `const i32 {name} = ...;`"));
                return Length::Failed;
            }
        } else if !self.global_decls.contains_key(name) {
            self.err(span, format!("cannot find the constant `{name}`"))
                .help("the length of an array is a number or the name of a `const`, e.g. `const i32 MAX = 100;`");
            return Length::Failed;
        }
        if let Some(decl) = self.global_decls.get(name) {
            let kind = decl.kind;
            if kind != GlobalKind::Const {
                let word = if kind == GlobalKind::Mut { "`static mut`" } else { "a `static`" };
                let t = decl.ty.as_ref().map(|t| t.0.to_string()).unwrap_or("i32".to_string());
                self.err(span, format!("the length of an array must be a `const`, but `{name}` is {word}"))
                    .help(format!("declare it as `const {t} {name} = ...;`"));
                return Length::Failed;
            }
        }
        if let Some(v) = self.const_value(name) {
            return Length::Number(v);
        }
        match self.computed_length(&(Expr::Var(name.to_string()), span.clone())) {
            Length::Number(v) => {
                self.note_length(span, name, v);
                Length::Number(v)
            }
            Length::Other => {
                self.err(span, format!("`{name}` cannot be used as a length"))
                    .label("not a whole number computed from numbers and other constants")
                    .help(format!("declare it as an integer constant, e.g. `const i32 {name} = 100;`"));
                Length::Failed
            }
            other => other,
        }
    }

    /// The length `i32[MAX * 2]`, `i32[seats(5)]`.
    fn calc_len(&mut self, c: &Spanned<Expr>) -> Length {
        let v = match self.const_int_expr(&c.0) {
            Some(v) => Length::Number(v),
            None => self.computed_length(c),
        };
        match v {
            Length::Number(v) => self.note_count(c, v),
            Length::Other => {
                self.err(&c.1, "the length of an array must be a whole number known when the program is compiled")
                    .label("not a constant")
                    .help("the length of an array is fixed when the program is compiled: use numbers, integer `const`s and calls of `const fn`s, e.g. `i32[100]`, `i32[MAX * 2]`");
            }
            _ => {}
        }
        v
    }

    /// `own V::Value fn read<V>(own V seed)` with `V::Value` = `usize`: nothing of `seed` is
    /// in the result of this call.
    fn note_unheld(&mut self, gp: &[(String, GP)], sig: &[Ty], ret: Type, env: &generics::Env, span: &Span) {
        let parts = std::cell::RefCell::new(Vec::new());
        holds_in(ret, &mut Vec::new(), &|t| {
            if let Type::Param(q) = t {
                parts.borrow_mut().push(q);
            }
            false
        });
        let lending: Vec<String> = parts.into_inner().into_iter().filter(|q| carries_borrow(self.subst_type(Type::Param(*q), env))).map(crate::types::param_name).collect();
        let unheld = |p: &Ty| {
            let (mut types, mut lens) = (Vec::new(), Vec::new());
            crate::types::params_in(p.base, &mut types, &mut lens);
            !shows_borrow(p.base)
                && !types.is_empty()
                && types.iter().all(|n| gp.iter().any(|g| g.0 == *n))
                && !lending.iter().any(|n| types.iter().any(|t| t == n.split("::").next().unwrap_or(n)))
        };
        let unheld = sig.iter().enumerate().filter(|(_, p)| unheld(p)).map(|x| x.0).collect();
        self.unheld_args.insert((span.start, span.end), unheld);
    }

    /// Calls `call_with` knowing which function is called (for globals it changes).
    fn set_call_effects(&mut self, key: Option<String>) {
        self.call_key = key.clone();
        self.call_effects = match key {
            Some(k) => Some(self.effects.get(&k).cloned().unwrap_or_default()),
            None => Some(Effects::anything()),
        };
    }

    /// A call must not change (or, for `mut` borrows, read) a `mut` global that is borrowed now.
    fn check_global_loans(&mut self, eff: &Effects, span: &Span, what: &str) {
        let mut reported = HashSet::default();
        for loan in self.loans.clone() {
            if self.vars[loan.target].global != Some(GlobalKind::Mut) {
                continue;
            }
            let g = self.vars[loan.target].name.clone();
            let writes = eff.writes.contains(&g);
            let reads = eff.reads.contains(&g);
            if !(eff.unknown || writes || (loan.mutable && reads)) || !reported.insert(g.clone()) {
                continue;
            }
            let how = if loan.mutable { "lent for changing" } else { "borrowed" };
            let label = if writes {
                format!("{what} changes `{g}`")
            } else if reads {
                format!("{what} reads `{g}`")
            } else {
                format!("a function value may change `{g}`")
            };
            let help = match loan.holder {
                Some(h) => {
                    let h = self.vars[h].name.clone();
                    format!("`{h}` still uses `{g}` after the call; finish using `{h}` first, or pass `{g}` to the function as a parameter")
                }
                None => format!("`{g}` is passed to this call and the function also uses the global directly; use only one of the two ways"),
            };
            self.err(span, format!("cannot call {what} while the global `{g}` is {how}"))
                .label(label)
                .note(loan.span.clone(), "borrowed here")
                .help(help);
        }
    }
}

impl Checker<'_> {
    /// Reports giving away (moving) a global, which must keep its value.
    fn global_give_away(&mut self, id: usize, span: &Span) {
        let name = self.vars[id].name.clone();
        let decl = self.vars[id].decl.clone();
        self.err(span, format!("cannot give away the global `{name}`"))
            .label("a global keeps its value for the whole program")
            .note(decl, "declared here")
            .help(format!("use a copy: `own {name}.copy()`"));
    }
}

/// Whether a block has a `return` anywhere (not counting lambdas).
fn block_has_return(b: &[Spanned<Stmt>]) -> bool {
    b.iter().any(|(s, _)| match s {
        Stmt::Return(_) => true,
        Stmt::Block(b) | Stmt::Unsafe(b) | Stmt::While { body: b, .. } | Stmt::DoWhile { body: b, .. } | Stmt::Foreach { body: b, .. } => block_has_return(b),
        Stmt::If { then_block, else_block, .. } => block_has_return(then_block) || else_block.as_ref().is_some_and(|e| block_has_return(e)),
        Stmt::For { init, step, body, .. } => block_has_return(init) || block_has_return(step) || block_has_return(body),
        Stmt::Match { arms, .. } => arms.iter().any(|a| block_has_return(&a.body)),
        _ => false,
    })
}

impl Checker<'_> {
    /// What `x[a..b]` gives for a type with `impl Index<Range>` (`string`).
    fn range_indexer(&mut self, t: Type) -> Option<Ty> {
        if t == Type::Unknown || is_array_like(t) || t.elem().is_some() {
            return None;
        }
        let ranges = [self.struct_ids.get("std::core::Range").copied(), self.struct_ids.get("std::core::RangeInclusive").copied()];
        for n in self.indexers_of(t) {
            let sig = self.methods.get(&(self.method_key(t, &n)?, n.clone()))?.clone();
            if sig.params.first().is_some_and(|p| matches!(p.base, Type::Struct(s) if ranges.contains(&Some(crate::types::instance_of(s).map(|i| i.0).unwrap_or(s))))) {
                return Some(sig.ret);
            }
        }
        None
    }

    /// Whether the type has `impl Len` (`$` is `len() - 1`).
    fn has_len(&self, t: Type) -> bool {
        crate::types::implements(t, "std::core::Len")
    }
}

/// The `own` / `mut` written before a type.
fn type_mark(t: &TypeExpr) -> Mode {
    match t {
        TypeExpr::Named { mark, .. } | TypeExpr::Tuple { mark, .. } | TypeExpr::Generic { mark, .. } | TypeExpr::Array { mark, .. } => *mark,
        _ => Mode::Read,
    }
}

/// The type with another `own` / `mut` before it.
fn with_mark(t: &TypeExpr, m: Mode) -> TypeExpr {
    let mut t = t.clone();
    match &mut t {
        TypeExpr::Named { mark, .. } | TypeExpr::Tuple { mark, .. } | TypeExpr::Generic { mark, .. } | TypeExpr::Array { mark, .. } => *mark = m,
        _ => {}
    }
    t
}

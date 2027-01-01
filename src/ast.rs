//! Abstract syntax tree of a Flint program.

use crate::tables::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;



/// Byte range in the source file.
pub type Span = Range<usize>;

/// A value together with its position in the source.
pub type Spanned<T> = (T, Span);

#[derive(Debug, Clone)]
pub struct Program {
    pub aliases: Vec<TypeAlias>,
    pub structs: Vec<StructDecl>,
    pub enums: Vec<EnumDecl>,
    pub impls: Vec<ImplBlock>,
    pub traits: Vec<TraitDecl>,
    pub funcs: Vec<Func>,
    /// Global variables, in the order they are written.
    pub globals: Vec<GlobalDecl>,
    /// `asm("...", ...);` outside functions (Rust's `global_asm!`): the lines and where they are written.
    pub global_asm: Vec<(String, Span)>,
    /// What the loader found that is allowed but probably not meant.
    pub warnings: Vec<crate::error::Diag>,
    /// Names brought in by `use` that their files do not write (see unused_use.rs).
    pub open_uses: crate::modules::unused_use::OpenUses,
    /// The program asks for sizes of types (`mem::sizeOf<T>()`): the interpreter then
    /// passes the type of every type parameter along.
    pub asks_sizes: bool,
    /// The traits that some `if const (T : Trait)` asks for.
    pub asks_traits: std::collections::BTreeSet<String>,
    /// What is `pub`, and which module (file) every part of the program comes from.
    pub vis: Visibility,
    /// Lifetimes written on types (`&'a Player`, `string<'a>`), by the place of the
    /// type. The types themselves are plain: the lifetimes are taken off them
    /// when the modules are joined, so only the checker needs to know them.
    pub lifetimes: HashMap<(usize, usize), LtNote>,
    /// Methods of one name that a type has from several traits (see same_names.rs).
    pub same_names: crate::same_names::SameNames,
    /// What assoc_consts.rs made of the constants of `impl`s and traits.
    pub consts: crate::assoc_consts::Lowered,
}

/// How an operand of `asm(...)` is used (Rust's `asm!` operands).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsmDir {
    /// `in(reg) x` – the value goes into a register.
    In,
    /// `out(reg) x` – the register's value is stored into `x` after the code
    /// (it may not share a register with an input).
    Out,
    /// `lateout(reg) x` – like `out`, but may reuse an input's register.
    LateOut,
    /// `inout(reg) x` – `x` goes in and the new value comes back into `x`.
    InOut,
    /// `const N` – a whole number known when compiling, written into the text.
    Const,
}

/// One operand of `asm(...)`.
#[derive(Debug, Clone)]
pub struct AsmOperand {
    pub dir: AsmDir,
    /// `None` = any general register (`reg`); `Some("a2")` = that register (`in("a2") x`).
    pub reg: Option<String>,
    /// The value read (`in`, `inout`, `const`); for `out`/`lateout` the place read as an expression.
    pub value: Spanned<Expr>,
    /// Where the result goes (`out`, `lateout`, `inout`).
    pub place: Option<Place>,
}

/// Modules and `pub`: filled by the parser (names written with `pub`) and by
/// the module loader (everything else).
#[derive(Debug, Clone, Default)]
pub struct Visibility {
    /// Top-level items written with `pub` (names as declared in their file).
    pub pub_items: HashSet<String>,
    /// Every part of the merged program: byte range, module name (`""` for the
    /// main file, `physics`, `std.math`) and file name for messages (`physics.fl`).
    pub files: Vec<(Span, String, String)>,
    /// Module of every top-level item, by its full name (`physics.Body`).
    pub item_module: HashMap<String, String>,
    /// Fields without `pub`: (struct, field).
    pub private_fields: HashSet<(String, String)>,
    /// Methods (of `impl Type`, not of a trait) without `pub`: (type, method).
    pub private_methods: HashSet<(String, String)>,
    /// The checked file is a module, not a program: it needs no `main`.
    pub library: bool,
    /// Modules marked `#![noStd]` (`""` = the main file).
    pub no_std_modules: HashSet<String>,
}

impl Visibility {
    /// Module and file name of the code at a byte offset.
    pub fn module_at(&self, offset: usize) -> Option<(&str, &str)> {
        self.files
            .iter()
            .find(|(r, _, _)| r.start <= offset && offset <= r.end)
            .map(|(_, m, f)| (m.as_str(), f.as_str()))
    }

    /// Whether code at `offset` may use a private part of an item of module `owner`.
    pub fn same_module(&self, offset: usize, owner: &str) -> bool {
        match self.module_at(offset) {
            Some((m, _)) => m == owner,
            None => true,
        }
    }

    /// File name of a module (`std/math.fl`).
    pub fn file_of(&self, module: &str) -> String {
        self.files
            .iter()
            .find(|(_, m, _)| m == module)
            .map(|(_, _, f)| f.clone())
            .unwrap_or_else(|| format!("{}.fl", module.replace("::", "/")))
    }
}

/// What kind of global variable a declaration makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlobalKind {
    /// `const i32 MAX = 100;` – known when the program is compiled; the value
    /// is put in at every use (like a number written there). Also inside functions.
    Const,
    /// `static i32[4] PRIMES = [...];` – known when the program is compiled, stored once.
    Static,
    /// `static mut u32 counter = 0;` – stored once, can be changed by any function.
    Mut,
}

/// `[const | static [mut]] type NAME = value;` outside of functions.
#[derive(Debug, Clone)]
pub struct GlobalDecl {
    pub kind: GlobalKind,
    /// `None` for the wrong form `NAME := value;` (reported by the checker).
    pub ty: Option<Spanned<TypeExpr>>,
    pub name: Spanned<String>,
    pub value: Option<Spanned<Expr>>,
    /// Problems found while parsing (`const mut`, `own` before the type, an old
    /// form without `const`/`static`), reported by the checker.
    pub bad: Option<(Span, String, String)>,
    /// `#[unsafe(export)] static ...` – C sees it under its plain name.
    pub export: bool,
    /// `#[unsafe(section(".rodata_desc"))] static ...` – the linker section of its storage.
    pub section: Option<String>,
}

/// `type Name = Target;`
#[derive(Debug, Clone)]
pub struct TypeAlias {
    pub name: Spanned<String>,
    pub target: Spanned<TypeExpr>,
}

/// `[copy] struct Name<T, i32 N> where T : Trait { type field; ... }`
#[derive(Debug, Clone)]
pub struct StructDecl {
    pub name: Spanned<String>,
    pub copy: bool,
    /// `extern "C" struct` – fields laid out like in C, so a pointer to it
    /// can be given to C functions.
    pub c_layout: bool,
    /// `#[packed]` – no unused bytes between the fields (Rust's `repr(packed)`).
    pub packed: bool,
    /// `union Name { ... }`: all fields share one place (Rust's `union`).
    pub union: bool,
    /// `#[align(16)]` – the address of a value is a multiple of this number, at
    /// least (Rust's `repr(align(16))`).
    pub align: Option<Spanned<u64>>,
    /// `<'a, 'b>` after the name: the lifetimes of what the fields borrow.
    pub lts: Vec<Spanned<String>>,
    pub generics: Vec<GenericParam>,
    pub wheres: Vec<WhereClause>,
    pub fields: Vec<FieldDecl>,
}

/// A parameter in `<...>` after the name of a function, struct or `impl`:
/// `T` (a type) or `i32 N` (a constant number, e.g. a length).
#[derive(Debug, Clone)]
pub struct GenericParam {
    pub name: Spanned<String>,
    /// The number type of a constant parameter (`i32` in `i32 N`).
    pub const_ty: Option<Spanned<String>>,
    /// `<Args...>` – any number of types (a variadic function).
    pub pack: bool,
    /// `<T = Self>` of a trait: the type when none is written. A name of a type.
    pub default: Option<Spanned<TypeExpr>>,
}

/// `where T : Comparable, Printable` – what a type parameter must be able to do.
#[derive(Debug, Clone)]
pub struct WhereClause {
    pub param: Spanned<String>,
    pub traits: Vec<Spanned<String>>,
    /// The type arguments of each trait (`Convert<f64>`), empty when none. The
    /// function traits have one, the function type: `bool Fn(i32)` is `Fn<bool fn(i32)>`.
    pub trait_args: Vec<Vec<Spanned<TypeExpr>>>,
    /// The lifetimes of each trait (`Deserializer<'de>`), empty when none.
    pub lts: Vec<Vec<Spanned<String>>>,
    /// The associated types asked for with each trait: `Iterator<Item = u8>`.
    pub assoc: Vec<Vec<(Spanned<String>, Spanned<TypeExpr>)>>,
}

/// `trait Name { ret fn name(this, Self other); ret fn other(this) { ... } }` –
/// method headers, and methods with a default body.
#[derive(Debug, Clone)]
pub struct TraitDecl {
    pub name: Spanned<String>,
    /// `<'de>` after the name: the lifetimes of the trait.
    pub lts: Vec<Spanned<String>>,
    /// `<T>` after the name (a generic trait such as `Convert<T>`).
    pub generics: Vec<GenericParam>,
    /// `type Output;`: types each impl names (associated types).
    pub assoc: Vec<Spanned<String>>,
    /// `type IntoIter : Iterator<Item = Item>;`: the traits of the associated
    /// types (`param` is the name of the type).
    pub assoc_bounds: Vec<WhereClause>,
    /// `trait DerefMut : Deref`: traits a type must have too (supertraits).
    pub supers: Vec<Spanned<String>>,
    /// The methods; a method without a default body has `has_body == false`.
    pub methods: Vec<Method>,
    /// `const u32 SIDES;`, `const u32 SIDES = 4;`: constants each impl has (see assoc_consts.rs).
    pub consts: Vec<AssocConst>,
    /// `unsafe trait`: who writes an `impl` of it guarantees what the compiler cannot check.
    pub is_unsafe: bool,
}

/// `const i32 MAX_HP = 100;` inside an `impl` or a trait.
#[derive(Debug, Clone)]
pub struct AssocConst {
    pub ty: Spanned<TypeExpr>,
    pub name: Spanned<String>,
    /// `None` for `const u32 SIDES;` (each impl of the trait gives the value).
    pub value: Option<Spanned<Expr>>,
    /// Span of `pub` when written (other modules may use the constant).
    pub pub_span: Option<Span>,
}

/// `[copy] enum Name [: type] { Variant, Variant = 2, Variant(T, U), Variant { T a, U b }, } [= Variant;]`
#[derive(Debug, Clone)]
pub struct EnumDecl {
    pub name: Spanned<String>,
    /// `<'a, 'b>` after the name, as on a struct.
    pub lts: Vec<Spanned<String>>,
    /// `<T>` after the name (a generic enum such as `Option<T>`).
    pub generics: Vec<GenericParam>,
    pub wheres: Vec<WhereClause>,
    /// Span of `copy`, when written.
    pub copy: Option<Span>,
    /// The number type after `:` (`enum Status : u8`).
    pub repr: Option<Spanned<String>>,
    pub variants: Vec<VariantDecl>,
    /// `#[align(16)]`, as on a struct.
    pub align: Option<Spanned<u64>>,
    /// `= Unknown;` after the braces: the variant used when a number fits none.
    pub default: Option<Spanned<String>>,
}

#[derive(Debug, Clone)]
pub struct VariantDecl {
    pub name: Spanned<String>,
    pub data: VariantData,
    /// `= 1` / `= -1` / `= 0xFF`: the literal text, whether it is negative, and its span.
    pub value: Option<(String, bool, Span)>,
}

/// What a variant carries.
#[derive(Debug, Clone)]
pub enum VariantData {
    /// `Red`
    None,
    /// `Circle(f32)`, `Point(f32, f32)`
    Tuple(Vec<Spanned<TypeExpr>>),
    /// `Rect { f32 w, f32 h }`
    Named(Vec<FieldDecl>),
}

/// The values given to a variant: `Shape::Circle(2.5)`, `Shape::Rect { w = 2.0, h = 3.0 }`.
#[derive(Debug, Clone)]
pub enum VariantArgs {
    /// `Color::Red`
    None,
    /// `Shape::Circle(2.5)`; the span is that of `( ... )`.
    Tuple(Vec<Spanned<Expr>>, Span),
    /// `Shape::Rect { w = 2.0, h = 3.0 }`
    Named(Vec<(Spanned<String>, Spanned<Expr>)>),
}

#[derive(Debug, Clone)]
pub struct FieldDecl {
    pub ty: Spanned<TypeExpr>,
    pub name: Spanned<String>,
    /// Written with `pub` (other modules may use the field).
    pub is_pub: bool,
}

/// `impl Name { methods }`, `impl<T> Pair<T> where ... { }`,
/// `impl Trait for Name { }`, `impl<T> Trait for Pair<T> where ... { }`
#[derive(Debug, Clone)]
pub struct ImplBlock {
    pub generics: Vec<GenericParam>,
    /// `Some(Trait)` in `impl Trait for Name`.
    pub trait_name: Option<Spanned<String>>,
    /// `<string>` in `impl Index<string> for Config` (only `Index` / `IndexMut`
    /// take one: the type of the key).
    pub trait_args: Vec<Spanned<TypeExpr>>,
    /// `<'de>` of the trait in `impl Deserialize<'de> for Token<'de>`.
    pub trait_lts: Vec<Spanned<String>>,
    /// ... and of the type.
    pub target_lts: Vec<Spanned<String>>,
    pub target: Spanned<String>,
    /// The type itself when the target is a tuple (`impl Trait for (string, u16)`);
    /// `target` is then its text.
    pub target_tuple: Option<Spanned<TypeExpr>>,
    /// `<T>` in `impl<T> Pair<T>`.
    pub target_args: Vec<Spanned<TypeExpr>>,
    pub wheres: Vec<WhereClause>,
    pub methods: Vec<Method>,
    /// `type Output = Vec2;`: the associated types of the trait.
    pub assoc: Vec<(Spanned<String>, Spanned<TypeExpr>)>,
    /// `const i32 MAX_HP = 100;`: constants of the type (see assoc_consts.rs).
    pub consts: Vec<AssocConst>,
    /// `unsafe` in `unsafe impl Send for Handle { }`.
    pub unsafe_at: Option<Span>,
}

/// A function inside `impl`. `receiver` says how it takes `this`:
/// `None` – no `this` (called as `Type::name()`), `Some(Mode::Read)` – `this`,
/// `Some(Mode::Mut)` – `mut this`, `Some(Mode::Own)` – `own this`.
#[derive(Debug, Clone)]
pub struct Method {
    pub receiver: Option<Spanned<Mode>>,
    pub func: Func,
    /// `false` for a method of a trait written with `;` instead of a body.
    pub has_body: bool,
    /// `extern` – no body in Flint: the interpreter (later the compiler)
    /// provides it. Only the standard library may use it for now.
    pub is_extern: bool,
    /// Span of `pub` when written (other modules may call the method).
    pub pub_span: Option<Span>,
}

/// How a parameter receives its argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// `T x` – read only: a shared borrow (copy types are simply copied).
    Read,
    /// `mut T x` – a mutable borrow: changes reach the caller's variable.
    Mut,
    /// `own T x` – takes ownership.
    Own,
}

/// A top-level declaration.
#[derive(Debug, Clone)]
pub enum Item {
    Alias(TypeAlias),
    Struct(StructDecl),
    Enum(EnumDecl),
    Impl(ImplBlock),
    Trait(TraitDecl),
    Func(Func),
    Global(GlobalDecl),
    /// `asm("...");` outside functions.
    Asm(Spanned<String>),
}

/// A type as written in the source.
#[derive(Debug, Clone)]
pub enum TypeExpr {
    /// `i32`, `Point`, `MyAlias`; on a return type also `own T` (a new value)
    /// and `mut T` (a borrow for changing). `mark` is `Mode::Read` when nothing
    /// is written.
    Named {
        name: String,
        mark: Mode,
        /// Written with an old syntax (`ref T`); reported by the checker.
        legacy: Option<OldType>,
    },
    /// `(i32, string)`; `mark` as for `Named` (on return types only).
    Tuple {
        elems: Vec<Spanned<TypeExpr>>,
        mark: Mode,
    },
    /// `Result<i32, string>` – a name with type arguments.
    Generic {
        name: String,
        args: Vec<Spanned<TypeExpr>>,
        mark: Mode,
    },
    /// `i32[3]` (fixed length), `i32[]` (a slice: any length, only borrowed);
    /// `i32[2][3]` is an array of 2 arrays of 3 (dimensions in index order).
    /// `mark` as for `Named` (on return types only).
    Array {
        elem: Box<Spanned<TypeExpr>>,
        len: Option<Spanned<String>>,
        /// The length when it is more than a number or a name (`i32[MAX * 2]`); `len` is
        /// then its text. The checker computes it and puts the number into `len`.
        calc: Option<Box<Spanned<Expr>>>,
        mark: Mode,
    },
    /// A computed number for a constant parameter, only among type arguments:
    /// `List<u8, { MAX * 2 }>`. `text` is how it is written. The checker computes it and puts
    /// the number there (`Named`).
    Value {
        text: String,
        calc: Box<Spanned<Expr>>,
    },
    /// A raw pointer, written in front and read left to right: `*mut i32` – a
    /// pointer to an `i32` that may be written through it (`writable`). Whether
    /// the pointer itself may change is said by the variable (`mut *mut i32 p`).
    /// `mark` is an `own` / `mut` written before the whole type (always an
    /// error on pointers). `old` (outermost level only): written in an old way.
    /// With `amp` a borrow written in the type: `&i32`, `&mut i32` (like Rust).
    Ptr {
        elem: Box<Spanned<TypeExpr>>,
        writable: bool,
        amp: bool,
        mark: Mode,
        old: Option<OldPtr>,
    },
    /// `i32 fn(i32, mut Point, own string)` – a function returning `ret`
    /// `extern "C" i32 fn(i32)` (`c_abi`): a C function (called the C way;
    /// the type of a named `extern "C"` function with a Flint body).
    Func {
        ret: Box<Spanned<TypeExpr>>,
        params: Vec<(Mode, Spanned<TypeExpr>)>,
        c_abi: bool,
    },
    /// `&'a Player`, `string<'a>`, `Pair<'a, 'b>` – a type with the lifetimes
    /// written on it (Rust's `&'a Player`, `&'a str`): one behind the `&` of a
    /// borrow, or those in `<>` of a type that holds borrows. The names are
    /// declared by their first use; the type itself is `inner`.
    Lifetime {
        names: Vec<Spanned<String>>,
        inner: Box<Spanned<TypeExpr>>,
    },
}

/// The lifetimes taken off one type (see `Program::lifetimes`).
#[derive(Debug, Clone)]
pub struct LtNote {
    pub names: Vec<Spanned<String>>,
    /// The name of the type with the `<>` they stand in; `None` behind `&`.
    pub on: Option<String>,
}

/// `inner` with the lifetimes `lts` written on it (see `TypeExpr::Lifetime`).
pub fn with_lifetimes(lts: &[Spanned<String>], inner: &TypeExpr) -> String {
    let names = lts.iter().map(|n| format!("'{}", n.0)).collect::<Vec<_>>().join(", ");
    let text = inner.to_string();
    match inner {
        TypeExpr::Ptr { amp: true, .. } => text.replacen('&', &format!("&{names} "), 1),
        TypeExpr::Generic { .. } => text.replacen('<', &format!("<{names}, "), 1),
        _ => format!("{text}<{names}>"),
    }
}


/// A pointer type written in an old way, parsed only to explain the new one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OldPtr {
    pub form: OldPtrForm,
    /// The pointer itself may change (`mut* mut u8 p`, `mut u8* p`).
    pub var_mut: bool,
    /// Written where a variable or parameter is declared.
    pub slot: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OldPtrForm {
    /// `i32*` / `i32* mut`
    Postfix,
    /// `const* mut i32 p` / `mut* mut i32 p`
    Qualified,
    /// `* mut i32`, with a space after the `*`
    Spaced,
}

/// Old ways to write a borrowed type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OldType {
    /// `ref T` / `ref mut T`
    Ref,
}

impl TypeExpr {
    /// Notes on a pointer type written in an old way that it belongs to a variable
    /// or parameter (with `mut` in front of it: `var_mut`). Returns whether the old
    /// form itself says that the variable may change (`mut* mut u8 p`).
    pub fn mark_ptr_slot(&mut self, var_mut: bool) -> bool {
        match self {
            TypeExpr::Ptr { old: Some(old), .. } => {
                old.slot = true;
                old.var_mut |= var_mut;
                old.var_mut
            }
            _ => false,
        }
    }
}

fn mark_prefix(mark: Mode) -> &'static str {
    match mark {
        Mode::Read => "",
        Mode::Own => "own ",
        Mode::Mut => "mut ",
    }
}

impl std::fmt::Display for TypeExpr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TypeExpr::Lifetime { names, inner } => f.write_str(&with_lifetimes(names, &inner.0)),
            TypeExpr::Named { name, mark, .. } => write!(f, "{}{name}", mark_prefix(*mark)),
            TypeExpr::Value { text, .. } => f.write_str(text),
            TypeExpr::Tuple { elems, mark } => {
                let elems: Vec<String> = elems.iter().map(|e| e.0.to_string()).collect();
                write!(f, "{}({})", mark_prefix(*mark), elems.join(", "))
            }
            TypeExpr::Generic { name, args, mark } => {
                let args: Vec<String> = args.iter().map(|e| e.0.to_string()).collect();
                write!(f, "{}{name}<{}>", mark_prefix(*mark), args.join(", "))
            }
            TypeExpr::Array { .. } => {
                // `i32[2][3]`: the element type first, then the lengths from outside in.
                let mut dims = String::new();
                let mut t = self;
                let mut first_mark = None;
                while let TypeExpr::Array { elem, len, mark, .. } = t {
                    first_mark.get_or_insert(*mark);
                    match len {
                        Some(n) => dims.push_str(&format!("[{}]", n.0)),
                        None => dims.push_str("[]"),
                    }
                    t = &elem.0;
                }
                if matches!(t, TypeExpr::Ptr { .. }) {
                    write!(f, "{}({t}){dims}", mark_prefix(first_mark.unwrap_or(Mode::Read)))
                } else {
                    write!(f, "{}{t}{dims}", mark_prefix(first_mark.unwrap_or(Mode::Read)))
                }
            }
            TypeExpr::Ptr { elem, writable, mark, amp: true, .. } => {
                write!(f, "{}&{}{}", mark_prefix(*mark), if *writable { "mut " } else { "" }, elem.0)
            }
            TypeExpr::Ptr { elem, writable, mark, .. } => {
                write!(f, "{}*{} {}", mark_prefix(*mark), if *writable { "mut" } else { "const" }, elem.0)
            }
            TypeExpr::Func { ret, params, c_abi } => {
                if *c_abi {
                    f.write_str("extern \"C\" ")?;
                }
                let params: Vec<String> = params
                    .iter()
                    .map(|(m, p)| match m {
                        Mode::Read => p.0.to_string(),
                        Mode::Mut => format!("mut {}", p.0),
                        Mode::Own => format!("own {}", p.0),
                    })
                    .collect();
                write!(f, "{} fn({})", ret.0, params.join(", "))
            }
        }
    }
}

/// `ret_type fn name(params) { body }` – also used for lambdas (named `<lambda>`)
/// and methods.
#[derive(Debug, Clone)]
pub struct Func {
    /// `const i32 fn f(...)` – may be called where a value must be known when compiling.
    pub is_const: bool,
    /// `move i32 fn(...) => ...`: a lambda that takes the variables it uses
    /// instead of borrowing them (Rust's `move`).
    pub by_move: bool,
    /// `unsafe T fn f(...)` – called only inside `unsafe { }`: the caller must keep
    /// rules the compiler cannot check. The body is not `unsafe` by itself.
    pub is_unsafe: bool,
    /// `#[trackCaller]` – a panic inside reports the place of the call (Rust's
    /// `#[track_caller]`).
    pub track_caller: bool,
    /// `extern "C" i32 fn abs(i32 x);` – a function of a C library (no body;
    /// called only inside `unsafe`, only in native programs).
    pub c_abi: bool,
    /// `extern T fn atomicLoad<T>(...);` in the standard library: a function
    /// without a body that the compiler provides.
    pub intrinsic: bool,
    /// `extern "C" i32 fn printf(u8* fmt, ...);` – more arguments may follow.
    pub variadic: bool,
    /// `extern "C" i32 fn onTick(i32 n) { ... }` – a Flint function that C can
    /// call (C calling convention), e.g. given to a C library as a callback.
    pub c_export: bool,
    /// `#[unsafe(export)] extern "C" void fn app_main() { ... }` – C sees the
    /// function under its plain name (`app_main`), like Rust's `#[unsafe(no_mangle)]`.
    pub export: bool,
    /// `#[unsafe(section(".iram1"))]` – the linker section the code goes to
    /// (Rust's `#[unsafe(link_section = "...")]`).
    pub section: Option<String>,
    /// `#[panicHandler]` – called when a `#![noStd]` program panics (Rust's `#[panic_handler]`).
    pub panic_handler: bool,
    /// `#[test]` – run by `flint test`, left out of the program otherwise (like in Rust).
    pub test: Option<TestAttr>,
    pub ret: Spanned<TypeExpr>,
    pub name: Spanned<String>,
    /// `&'a this`, `&'a mut this`: the lifetime of the borrow of `this` (Rust's `&'a self`).
    pub this_lt: Option<Spanned<String>>,
    /// `&this`, `&mut this`, `&'a this`: in the body `this` is a `&T`, like a parameter
    /// `&T p` (it fits a `&T`, and `*this` is the value).
    pub this_amp: bool,
    /// `<T, i32 N>` after the name (a generic function).
    pub generics: Vec<GenericParam>,
    pub params: Vec<Param>,
    pub wheres: Vec<WhereClause>,
    pub contracts: Contracts,
    /// `#[proof(trusted)]`: its contract is believed, not proven (the place of the mark).
    pub trusted: Option<Span>,
    /// `if (!(i < a.len)) { panic("..."); }` for every condition of `req` (made by
    /// `contracts::add_checks`). They run before the body when the call was not proven.
    pub checks: Block,
    pub body: Block,
}

/// `#[test]` and what stands with it. `Some(None)` = the attribute without a text.
#[derive(Debug, Clone, Default)]
pub struct TestAttr {
    /// `#[ignore]`, `#[ignore = "needs the network"]`.
    pub ignore: Option<Option<String>>,
    /// `#[shouldPanic]`, `#[shouldPanic(expected = "out of bounds")]`.
    pub should_panic: Option<Option<String>>,
}

/// The name of the returned value in `ens`.
pub const RESULT: &str = "result";

/// `req i < a.len, a.len > 0 ens result >= 0` between the header and the body:
/// what must hold when the function is called, and what holds when it returns.
/// `contracts.rs` checks names and types, `prove.rs` proves them.
#[derive(Debug, Clone, Default)]
pub struct Contracts {
    pub req: Vec<Spanned<Expr>>,
    pub ens: Vec<Spanned<Expr>>,
    /// All of it, from the first `req` / `ens` to the last condition.
    pub span: Option<Span>,
    /// The conditions of `req` and `ens` as they are written, for messages.
    pub req_text: Vec<String>,
    pub ens_text: Vec<String>,
    /// Set in the copy of the program whose bodies are the conditions
    /// (see `contracts::check`), never by the parser.
    pub checking: bool,
}

/// `[mut | own] type name`
#[derive(Debug, Clone)]
pub struct Param {
    pub mode: Mode,
    pub mode_span: Option<Span>,
    pub ty: Spanned<TypeExpr>,
    pub name: Spanned<String>,
    /// `Args... args` – takes all the remaining arguments (one per type of the pack `Args`).
    pub pack: bool,
    /// `const string fmt` – the argument must be known when the program is compiled.
    pub const_span: Option<Span>,
    /// `mut *mut u8 p`, `mut &'a Player p`: the variable `p` of the function can be
    /// pointed elsewhere (Rust's `mut p: *mut u8`); the caller's value stays as it is.
    pub rebind: bool,
}

/// One step of a place: `.field` / `.0`, or `[index]` (with the span of `[...]`).
#[derive(Debug, Clone)]
pub enum Seg {
    Field(Spanned<String>),
    Index(Box<Spanned<Expr>>, Span),
}

/// Something that can be changed or borrowed: `x`, `p.x`, `r.pos.y`, `a[i]`, `m[r][c].x`.
#[derive(Debug, Clone)]
pub struct Place {
    pub root: Spanned<String>,
    pub path: Vec<Seg>,
}

impl Place {
    pub fn is_plain_var(&self) -> bool {
        self.path.is_empty()
    }

    /// The place read as an expression (`p.x` → field access), used for `p.x += 1`.
    pub fn to_expr(&self) -> Spanned<Expr> {
        let root = (Expr::Var(self.root.0.clone()), self.root.1.clone());
        self.path.iter().fold(root, |base, seg| match seg {
            Seg::Field(f) => {
                let span = base.1.start..f.1.end;
                (
                    Expr::Field {
                        base: Box::new(base),
                        field: f.clone(),
                    },
                    span,
                )
            }
            Seg::Index(i, brackets) => {
                let span = base.1.start..brackets.end;
                (
                    Expr::Index {
                        base: Box::new(base),
                        index: i.clone(),
                    },
                    span,
                )
            }
        })
    }

    /// `p.pos.x`, `a[..]` as text, for messages (indexes are shown as `[..]`).
    pub fn text(&self) -> String {
        let mut s = self.root.0.clone();
        for seg in &self.path {
            match seg {
                Seg::Field(f) => {
                    s.push('.');
                    s.push_str(&f.0);
                }
                Seg::Index(i, _) => s.push_str(&format!("[{}]", expr_text(&i.0).unwrap_or("..".to_string()))),
            }
        }
        s
    }
}

/// Short source-like text of simple expressions (`i`, `3`, `$ - 1`), for messages.
pub fn expr_text(e: &Expr) -> Option<String> {
    Some(match e {
        Expr::Var(n) => n.clone(),
        Expr::Int(t) => t.clone(),
        Expr::Dollar => "$".to_string(),
        Expr::Field { base, field } => format!("{}.{}", expr_text(&base.0)?, field.0),
        Expr::Index { base, index } => format!("{}[{}]", expr_text(&base.0)?, expr_text(&index.0)?),
        Expr::Binary(l, op, r) => format!("{} {} {}", expr_text(&l.0)?, op.symbol(), expr_text(&r.0)?),
        _ => return None,
    })
}

/// Whether the expression is a place reached through a pointer: `*p`,
/// `(*p).x`, `(*p)[i]` (something `=` can write to).
pub fn is_deref_place(e: &Expr) -> bool {
    match e {
        Expr::Deref(_) => true,
        Expr::Field { base, .. } | Expr::Index { base, .. } => is_deref_place(&base.0),
        _ => false,
    }
}

/// The pointer expression of a place reached through a pointer (`p` in `(*p).x`).
pub fn deref_root(e: &Expr) -> Option<&Spanned<Expr>> {
    match e {
        Expr::Deref(p) => Some(p),
        Expr::Field { base, .. } | Expr::Index { base, .. } => deref_root(&base.0),
        _ => None,
    }
}

/// `x`, `p.pos.x`, `a[i].x` as a place; `None` if the expression is not one.
pub fn expr_to_place(e: &Spanned<Expr>) -> Option<Place> {
    match &e.0 {
        Expr::Var(n) => Some(Place {
            root: (n.clone(), e.1.clone()),
            path: Vec::new(),
        }),
        Expr::Field { base, field } => {
            let mut p = expr_to_place(base)?;
            p.path.push(Seg::Field(field.clone()));
            Some(p)
        }
        Expr::Index { base, index } => {
            let mut p = expr_to_place(base)?;
            p.path.push(Seg::Index(index.clone(), base.1.end..e.1.end));
            Some(p)
        }
        _ => None,
    }
}

/// The value of a number written with literals only (`3`, `2 * 8`), used for
/// array lengths in `[value; count]`. `None` when it is not such a constant.
pub fn const_int(e: &Expr) -> Option<i128> {
    match e {
        Expr::Int(t) => crate::types::parse_int_literal(t).and_then(|v| i128::try_from(v).ok()),
        Expr::Unary(UnOp::Neg, i) => const_int(&i.0).map(|v| -v),
        Expr::Unary(UnOp::Not, i) => const_int(&i.0).map(|v| !v),
        Expr::Binary(l, op, r) => {
            let (a, b) = (const_int(&l.0)?, const_int(&r.0)?);
            match op {
                BinOp::Add => a.checked_add(b),
                BinOp::Sub => a.checked_sub(b),
                BinOp::Mul => a.checked_mul(b),
                BinOp::Div if b != 0 => a.checked_div(b),
                BinOp::Rem if b != 0 => a.checked_rem(b),
                BinOp::BitAnd => Some(a & b),
                BinOp::BitOr => Some(a | b),
                BinOp::BitXor => Some(a ^ b),
                BinOp::Shl if (0..64).contains(&b) => a.checked_mul(1i128 << b),
                BinOp::Shr if (0..64).contains(&b) => Some(a >> b),
                _ => None,
            }
        }
        _ => None,
    }
}

pub type Block = Vec<Spanned<Stmt>>;

#[derive(Debug, Clone)]
pub enum Stmt {
    /// `x := value;` / `type x = value;` (with optional `mut`)
    Let {
        mutable: bool,
        ty: Option<Spanned<TypeExpr>>,
        name: Spanned<String>,
        value: Spanned<Expr>,
        /// Set when the source contains the forbidden form `type x := value;`.
        colon_eq_with_type: Option<Span>,
    },
    /// `q, r := value;`, `mut a, _ := value;` – takes a tuple apart. `_` ignores
    /// an element; the flag marks a `mut` variable.
    LetTuple {
        names: Vec<(bool, Spanned<String>)>,
        value: Spanned<Expr>,
    },
    /// `match (value) { Ok(n) => { ... } Err(e) => { ... } }`
    Match {
        value: Spanned<Expr>,
        arms: Vec<MatchArm>,
    },
    /// `x = value;`, `p.x = value;`
    Assign { target: Place, value: Spanned<Expr> },
    /// `asm("add {0}, {1}, {2}", out(reg) r, in(reg) a, in(reg) b);` – machine code
    /// written in assembler (Rust's `asm!`), only inside `unsafe`. The text lines are joined with newlines.
    Asm { template: Spanned<String>, operands: Vec<AsmOperand> },
    /// `if (cond) { ... } else { ... }` – `else if` is stored as an else block with one `If`.
    If {
        cond: Spanned<Expr>,
        then_block: Block,
        else_block: Option<Block>,
    },
    /// `while (cond) { ... }`
    While { cond: Spanned<Expr>, body: Block },
    /// `do { ... } while (cond);` – the body runs at least once.
    DoWhile { body: Block, cond: Spanned<Expr> },
    /// `for (init; cond; step) { ... }` – every part may be empty; `init` and
    /// `step` may hold several statements separated by `,`. Variables declared
    /// in `init` are visible only in the loop.
    For {
        init: Vec<Spanned<Stmt>>,
        cond: Option<Spanned<Expr>>,
        step: Vec<Spanned<Stmt>>,
        body: Block,
    },
    /// `foreach (x in a) { ... }`, `foreach (mut x in a) { ... }`,
    /// `foreach (i in 1..10) { ... }`
    Foreach {
        mutable: bool,
        var: Spanned<String>,
        iter: ForeachIter,
        body: Block,
    },
    /// `i32 x;` / `mut i32 x;` – a variable that gets its value later by `x = ...;`.
    /// Without `mut` it gets it exactly once; it cannot be read before that.
    Uninit {
        mutable: bool,
        ty: Spanned<TypeExpr>,
        name: Spanned<String>,
    },
    /// `const i32 N = 4;` inside a function: known when compiling, usable as an array length.
    Const {
        ty: Spanned<TypeExpr>,
        name: Spanned<String>,
        value: Spanned<Expr>,
    },
    /// `break;` – leaves the innermost loop.
    Break,
    /// `continue;` – goes on with the next round of the innermost loop.
    Continue,
    /// `return;` / `return value;`
    Return(Option<Spanned<Expr>>),
    /// `expr;`
    Expr(Spanned<Expr>),
    /// `*p = value;`, `(*p).x = value;`, `(*p)[i] = value;` – writes through a
    /// pointer. `target` is the whole left side (it contains an `Expr::Deref`).
    DerefAssign {
        target: Spanned<Expr>,
        value: Spanned<Expr>,
    },
    /// `unsafe { ... }` – a block where pointers may be dereferenced.
    Unsafe(Block),
    /// `const { ... }` – runs when the program is compiled (for every call, with
    /// the values of the `const` parameters); a `panic` in it is a compile error.
    ConstBlock(Block),
    /// `{ ... }` – a block of its own: its variables end (and are dropped) at `}`.
    Block(Block),
    /// The value of an arm of a `match` with a value (`Expr::Match`): always the last
    /// statement of the body of the arm.
    Value(Spanned<Expr>),
    /// `i32 fn fact(i32 n) { ... }` inside a function: seen only in this block. The module
    /// loader makes a function of the module out of it (`modules::Renamer::inner_fn`), so
    /// no block has it after that.
    Func(Box<Func>),
}

/// What `foreach` goes through.
#[derive(Debug, Clone)]
pub enum ForeachIter {
    /// An array or a slice.
    Items(Spanned<Expr>),
    /// `lo..hi` (with `hi`) or `lo..<hi` (without `hi`).
    Range {
        lo: Spanned<Expr>,
        hi: Spanned<Expr>,
        inclusive: bool,
    },
}

/// One arm of `match`: `Ok(n) => { ... }`, `Shape::Circle(r) => { ... }`,
/// `Color::Red => { ... }`, `Shape::Rect { w, h } => { ... }`, `_ => { ... }`,
/// `Sat | Sun => { ... }`.
#[derive(Debug, Clone)]
pub struct MatchArm {
    /// The patterns with `|` between them (at least one).
    pub pats: Vec<Pattern>,
    pub body: Block,
    /// Written without a block: `Sat => value,`, `Sat => return x,`.
    pub short: bool,
}

/// One pattern of an arm.
#[derive(Debug, Clone)]
pub struct Pattern {
    /// `Shape` in `Shape::Circle(r)`; `None` when only the case is written (`Ok(n)`, `Circle(r)`).
    pub enum_name: Option<Spanned<String>>,
    /// The case: `Ok`, `Err`, a variant name, or `_` (every other case).
    pub name: Spanned<String>,
    pub bindings: PatBinds,
}

impl MatchArm {
    pub fn new(name: Spanned<String>, bindings: PatBinds, body: Block) -> Self {
        MatchArm { pats: vec![Pattern { enum_name: None, name, bindings }], body, short: false }
    }

    /// The names the body can use: every pattern of the arm gives the same ones.
    pub fn names(&self) -> Vec<&Spanned<String>> {
        self.pats[0].bindings.names()
    }

    /// The pattern for a value of the case `case` (`_` fits every case).
    pub fn pattern_for(&self, case: &str) -> Option<&Pattern> {
        self.pats.iter().find(|p| p.name.0 == case || p.name.0 == "_")
    }

    /// The patterns that lead to the same start of the body: those without names
    /// together, each pattern with names on its own.
    pub fn ways(&self) -> Vec<Vec<&Pattern>> {
        let (named, plain): (Vec<&Pattern>, Vec<&Pattern>) = self.pats.iter().partition(|p| !p.bindings.names().is_empty());
        let mut out: Vec<Vec<&Pattern>> = named.into_iter().map(|p| vec![p]).collect();
        if !plain.is_empty() {
            out.push(plain);
        }
        out
    }
}

/// The names a `match` arm gives to the data of the case.
#[derive(Debug, Clone)]
pub enum PatBinds {
    /// `Color::Red`, `_`
    None,
    /// `Ok(n)`, `Shape::Point(x, _)`
    Tuple(Vec<Spanned<String>>),
    /// `Shape::Rect { w, h }`
    Named(Vec<Spanned<String>>),
}

impl PatBinds {
    /// The names this pattern declares (without `_`).
    pub fn names(&self) -> Vec<&Spanned<String>> {
        match self {
            PatBinds::None => Vec::new(),
            PatBinds::Tuple(v) | PatBinds::Named(v) => v.iter().filter(|n| n.0 != "_").collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
    /// `~x`: not Flint syntax (C bit flip), only kept to explain `!x`.
    Tilde,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    And,
    Or,
    /// `&`, `|`, `^` on integers (and `bool`), `<<`, `>>`.
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Gt => ">",
            BinOp::Le => "<=",
            BinOp::Ge => ">=",
            BinOp::And => "&&",
            BinOp::Or => "||",
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
        }
    }
}

#[derive(Debug, Clone)]
pub enum Expr {
    /// `args...` – the values of the pack parameter `args`, given on as arguments of a call.
    Spread(String),
    /// `if const (T : Debug)`: whether the type parameter has the traits, known when
    /// compiling. Only as the condition of an `if` (see `Stmt::If`).
    HasTrait(Box<WhereClause>),
    /// Integer literal as written (e.g. `1_000`, `0xFF`). Its type is decided by the checker.
    Int(String),
    /// Float literal as written.
    Float(String),
    Bool(bool),
    Str(String),
    /// `includeBytes("logo.png")` – the bytes of a file, a `u8[]` that lives as long as the program.
    Bytes(Arc<[u8]>),
    /// `'A'` – a `char`.
    Char(char),
    /// Use of a variable (or of a named function as a value).
    Var(String),
    /// `own x` – gives the value of `x` away; `own b.copy()` – a new value.
    Own(Box<Spanned<Expr>>),
    /// `mut x`, `mut p.pos` – lends a variable (or one of its fields) for changing.
    MutRef(Place),
    /// `mut pick(...)` – keeps the borrow for changing returned by a `mut T fn`.
    MutOf(Box<Spanned<Expr>>),
    /// Old syntax (`&x`, `@x`, `*r`) – kept only to report a helpful error.
    Legacy {
        msg: String,
        help: String,
        inner: Box<Spanned<Expr>>,
    },
    Unary(UnOp, Box<Spanned<Expr>>),
    /// `(f32)x` – converts a number to another number type (C#-style cast).
    /// `ty` is a built-in type name.
    Cast {
        ty: Spanned<String>,
        inner: Box<Spanned<Expr>>,
    },
    Binary(Box<Spanned<Expr>>, BinOp, Box<Spanned<Expr>>),
    /// `(a, b)` – a tuple.
    Tuple(Vec<Spanned<Expr>>),
    /// `try f(x)` – the value of an `Ok`; an `Err` is returned from the function.
    Try(Box<Spanned<Expr>>),
    /// `cond ? a : b`
    Ternary(Box<Spanned<Expr>>, Box<Spanned<Expr>>, Box<Spanned<Expr>>),
    /// `match (day) { Sat | Sun => "free", _ => "work" }` – the value of the arm that fits.
    Match {
        value: Box<Spanned<Expr>>,
        arms: Vec<MatchArm>,
    },
    /// `callee(args)` – the callee is a function name or any expression of a function type.
    Call(Box<Spanned<Expr>>, Vec<Spanned<Expr>>),
    /// `i32 fn(i32 x) => x * 2` – the short form is stored as a body with one `return`.
    Lambda(Box<Func>),
    /// `[1, 2, 3]` – an array with these values.
    Array(Vec<Spanned<Expr>>),
    /// `[0; 100]`, `[0; 2, 3]` – `value` repeated; counts from outside in.
    ArrayRepeat {
        value: Box<Spanned<Expr>>,
        counts: Vec<Spanned<Expr>>,
    },
    /// `a[i]` – an element (0-based, checked at run time).
    Index {
        base: Box<Spanned<Expr>>,
        index: Box<Spanned<Expr>>,
    },
    /// `a[1..4]` (inclusive), `a[1..<4]` (without 4) – a borrow of a part of
    /// an array. `mutable` is set by `mut a[1..4]`.
    Slice {
        base: Box<Spanned<Expr>>,
        lo: Box<Spanned<Expr>>,
        hi: Box<Spanned<Expr>>,
        inclusive: bool,
        mutable: bool,
    },
    /// `$` inside `[ ]` – the index of the last element.
    Dollar,
    /// No value: the result of `out(reg) x` of `asm`, and a placeholder while the
    /// tree is rebuilt. Written in a program, `undefined` is an error with a hint.
    Undefined,
    /// `Point { x = 1, y = 2 }`, `Pair<i32, string> { ... }` (`targs`)
    StructLit {
        name: Spanned<String>,
        targs: Vec<Spanned<TypeExpr>>,
        fields: Vec<(Spanned<String>, Spanned<Expr>)>,
    },
    /// `p.x`, `t.0`
    Field {
        base: Box<Spanned<Expr>>,
        field: Spanned<String>,
    },
    /// `p.sum()` – a method, a built-in method (`copy`, `replace`) or a field
    /// holding a function.
    MethodCall {
        recv: Box<Spanned<Expr>>,
        method: Spanned<String>,
        /// `wire.next<ToHost>()`: the method's own type arguments, written out.
        targs: Vec<Spanned<TypeExpr>>,
        args: Vec<Spanned<Expr>>,
        /// Written `Type::name(args)` (`i32::parse(s)`, `E::count()`), not `value.name(args)`.
        path: bool,
        /// `(h as Pilot).fly()`: the trait whose method is meant, with its type arguments.
        of: Option<Box<Chosen>>,
    },
    /// `i++`, `++i`, `p.x--` – changes an integer place by one. Postfix
    /// returns the old value, prefix the new one.
    IncDec {
        place: Place,
        increment: bool,
        prefix: bool,
    },
    /// `Color::Red`, `Shape::Circle(2.5)`, `Shape::Rect { w = 2.0, h = 3.0 }` – a
    /// value of an enum; also `Status::from(n)` (variant name `from`).
    Variant {
        ty: Spanned<String>,
        /// `<i32>` in `Option<i32>::None` (a generic enum with its arguments written out).
        targs: Vec<Spanned<TypeExpr>>,
        variant: Spanned<String>,
        args: VariantArgs,
        /// `Shape::read<Header>(...)`: the type arguments of a function of the enum itself.
        fn_targs: Vec<Spanned<TypeExpr>>,
    },
    /// `&x`, `&mut x`, `&a[i]`, `&p.pos` – the address of a place (a raw pointer).
    /// `raw`: `&raw const x`, `&raw mut x` – also for a `static mut`, `*p` and
    /// fields of packed structs.
    AddrOf {
        mutable: bool,
        raw: bool,
        inner: Box<Spanned<Expr>>,
    },
    /// `*p` – the value a pointer points to (only inside `unsafe`).
    Deref(Box<Spanned<Expr>>),
    /// `(u32*)0x40021000` – an integer address turned into a pointer.
    PtrCast {
        ty: Spanned<TypeExpr>,
        inner: Box<Spanned<Expr>>,
    },
    /// `(*p)++`, `++(*p)`, `(*p).count--` – changes an integer behind a pointer by one.
    DerefIncDec {
        target: Box<Spanned<Expr>>,
        increment: bool,
        prefix: bool,
    },
    /// `Point::origin` – a function of a struct without `this`;
    /// `List<u8, 16>::empty` with type arguments (`targs`).
    Path {
        ty: Spanned<String>,
        targs: Vec<Spanned<TypeExpr>>,
        name: Spanned<String>,
        /// `File::read<Header>(...)`: the function's own type arguments (only in a call).
        fn_targs: Vec<Spanned<TypeExpr>>,
    },
    /// `max<i32>` – a generic function with its type arguments written out
    /// (only as the function of a call: `max<i32>(a, b)`).
    GenericFn {
        name: Spanned<String>,
        targs: Vec<Spanned<TypeExpr>>,
    },
}

/// The trait in `(value as Trait<Args>).method()`.
#[derive(Debug, Clone)]
pub struct Chosen {
    pub name: Spanned<String>,
    pub args: Vec<Spanned<TypeExpr>>,
}

/// Ends the name in `Expr::Path { ty: Trait, targs: [Type, Args...], name }`, which the
/// parser makes of `(Type as Trait<Args>)::name`; assoc_consts.rs resolves it.
pub const OF_TRAIT: &str = "\u{2BA}as";

/// A type as written (for names made from types, e.g. `index[string]`).
pub fn type_expr_text(t: &TypeExpr) -> String {
    match t {
        TypeExpr::Lifetime { inner, .. } => type_expr_text(&inner.0),
        TypeExpr::Named { name, .. } | TypeExpr::Value { text: name, .. } => name.clone(),
        TypeExpr::Tuple { elems, .. } => format!("({})", elems.iter().map(|e| type_expr_text(&e.0)).collect::<Vec<_>>().join(", ")),
        TypeExpr::Generic { name, args, .. } => format!("{name}<{}>", args.iter().map(|e| type_expr_text(&e.0)).collect::<Vec<_>>().join(", ")),
        TypeExpr::Array { elem, len, .. } => format!("{}[{}]", type_expr_text(&elem.0), len.as_ref().map(|l| l.0.as_str()).unwrap_or("")),
        TypeExpr::Ptr { elem, writable, amp: true, .. } => format!("&{}{}", if *writable { "mut " } else { "" }, type_expr_text(&elem.0)),
        TypeExpr::Ptr { elem, writable, .. } => format!("* {} {}", if *writable { "mut" } else { "const" }, type_expr_text(&elem.0)),
        TypeExpr::Func { ret, params, c_abi } => format!(
            "{}{} fn({})",
            if *c_abi { "extern \"C\" " } else { "" },
            type_expr_text(&ret.0),
            params.iter().map(|(_, p)| type_expr_text(&p.0)).collect::<Vec<_>>().join(", ")
        ),
    }
}

/// The name a method of an impl of a generic trait gets, so that a type can
/// have the trait once for each list of arguments: `mul[f64]` of `impl Mul<f64>`.
/// A method of an impl without trait arguments keeps its name.
pub fn variant_name(method: &str, args: &[Spanned<TypeExpr>]) -> String {
    if args.is_empty() {
        return method.to_string();
    }
    format!("{method}[{}]", args.iter().map(|a| type_expr_text(&a.0)).collect::<Vec<_>>().join(", "))
}

impl ImplBlock {
    /// The type after `for`.
    pub fn target_type(&self) -> TypeExpr {
        if let Some(t) = &self.target_tuple {
            return t.0.clone();
        }
        if let Some((elem, len)) = self.target.0.strip_suffix(']').and_then(|t| t.split_once('[')) {
            return TypeExpr::Array {
                elem: Box::new((TypeExpr::Named { name: elem.to_string(), mark: Mode::Read, legacy: None }, 0..0)),
                len: (!len.is_empty()).then(|| (len.to_string(), 0..0)),
                calc: None,
                mark: Mode::Read,
            };
        }
        if self.target_args.is_empty() {
            TypeExpr::Named { name: self.target.0.clone(), mark: Mode::Read, legacy: None }
        } else {
            TypeExpr::Generic { name: self.target.0.clone(), args: self.target_args.clone(), mark: Mode::Read }
        }
    }
}

/// The type and the method of a full name: `(std::net::IpAddr, u16)` and
/// `asRef[std::path::Path]`; a `::` inside brackets belongs to an argument.
pub fn split_method(full: &str) -> Option<(&str, &str)> {
    let b = full.as_bytes();
    let mut depth = 0;
    for i in (1..b.len()).rev() {
        match b[i] {
            b')' | b']' | b'>' => depth += 1,
            b'(' | b'[' | b'<' => depth -= 1,
            b':' if depth == 0 && b[i - 1] == b':' => return Some((&full[..i - 1], &full[i + 1..])),
            _ => {}
        }
    }
    None
}

/// The name of a method as written (`mul` of `mul[f64]`).
pub fn base_method_name(name: &str) -> &str {
    name.split('[').next().unwrap_or(name)
}

/// The name a method `index` / `indexMut` of `impl Index<K>` gets, so that a
/// type can have one for each key type: `index[string]`.
pub fn indexer_name(method: &str, key: &TypeExpr) -> String {
    format!("{method}[{}]", type_expr_text(key))
}

/// The name a member written with a leading `.` stands for until its
/// `using (...) { }` block gives it the real variable (`.x = 1` is `p.x = 1`).
pub const USING_DOT: &str = ".";

/// Gives the leading-`.` members of a `using` block the block's variable.
/// Inner `using` blocks were resolved first, so what is left belongs here.
pub fn resolve_using(body: &mut Block, name: &str) {
    for s in body.iter_mut() {
        using_stmt(&mut s.0, name);
    }
}

fn using_place(p: &mut Place, name: &str) {
    if p.root.0 == USING_DOT {
        p.root.0 = name.to_string();
    }
    for seg in &mut p.path {
        if let Seg::Index(i, _) = seg {
            using_expr(i, name);
        }
    }
}

fn using_stmt(s: &mut Stmt, name: &str) {
    match s {
        Stmt::Let { value, .. } | Stmt::LetTuple { value, .. } | Stmt::Const { value, .. } => using_expr(value, name),
        Stmt::Match { value, arms } => {
            using_expr(value, name);
            for a in arms {
                resolve_using(&mut a.body, name);
            }
        }
        Stmt::Asm { operands, .. } => {
            for o in operands {
                using_expr(&mut o.value, name);
                if let Some(p) = &mut o.place {
                    using_place(p, name);
                }
            }
        }
        Stmt::Assign { target, value } => {
            using_place(target, name);
            using_expr(value, name);
        }
        Stmt::If { cond, then_block, else_block } => {
            using_expr(cond, name);
            resolve_using(then_block, name);
            if let Some(b) = else_block {
                resolve_using(b, name);
            }
        }
        Stmt::While { cond, body } | Stmt::DoWhile { body, cond } => {
            using_expr(cond, name);
            resolve_using(body, name);
        }
        Stmt::For { init, cond, step, body } => {
            resolve_using(init, name);
            if let Some(c) = cond {
                using_expr(c, name);
            }
            resolve_using(step, name);
            resolve_using(body, name);
        }
        Stmt::Foreach { iter, body, .. } => {
            match iter {
                ForeachIter::Items(e) => using_expr(e, name),
                ForeachIter::Range { lo, hi, .. } => {
                    using_expr(lo, name);
                    using_expr(hi, name);
                }
            }
            resolve_using(body, name);
        }
        Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Value(e) => using_expr(e, name),
        Stmt::DerefAssign { target, value } => {
            using_expr(target, name);
            using_expr(value, name);
        }
        Stmt::Unsafe(b) | Stmt::Block(b) | Stmt::ConstBlock(b) => resolve_using(b, name),
        // (`.x` in a function inside the block is no use of the value: it does not see it)
        Stmt::Uninit { .. } | Stmt::Break | Stmt::Continue | Stmt::Return(None) | Stmt::Func(_) => {}
    }
}

fn using_expr(e: &mut Spanned<Expr>, name: &str) {
    match &mut e.0 {
        Expr::Spread(_) => {}
        Expr::Var(n) => {
            if n == USING_DOT {
                *n = name.to_string();
            }
        }
        Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Char(_) | Expr::Str(_) | Expr::Bytes(_) | Expr::Dollar | Expr::Undefined | Expr::HasTrait(_) | Expr::Path { .. } | Expr::GenericFn { .. } => {}
        Expr::Own(i)
        | Expr::MutOf(i)
        | Expr::Unary(_, i)
        | Expr::Cast { inner: i, .. }
        | Expr::Try(i)
        | Expr::AddrOf { inner: i, .. }
        | Expr::Deref(i)
        | Expr::PtrCast { inner: i, .. }
        | Expr::DerefIncDec { target: i, .. }
        | Expr::Legacy { inner: i, .. } => using_expr(i, name),
        Expr::MutRef(p) | Expr::IncDec { place: p, .. } => using_place(p, name),
        Expr::Binary(a, _, b) => {
            using_expr(a, name);
            using_expr(b, name);
        }
        Expr::Ternary(a, b, c) => {
            using_expr(a, name);
            using_expr(b, name);
            using_expr(c, name);
        }
        Expr::Match { value, arms } => {
            using_expr(value, name);
            for a in arms {
                resolve_using(&mut a.body, name);
            }
        }
        Expr::Tuple(items) | Expr::Array(items) => {
            for i in items {
                using_expr(i, name);
            }
        }
        Expr::Call(f, args) => {
            using_expr(f, name);
            for a in args {
                using_expr(a, name);
            }
        }
        Expr::Lambda(f) => resolve_using(&mut f.body, name),
        Expr::ArrayRepeat { value, counts } => {
            using_expr(value, name);
            for c in counts {
                using_expr(c, name);
            }
        }
        Expr::Index { base, index } => {
            using_expr(base, name);
            using_expr(index, name);
        }
        Expr::Slice { base, lo, hi, .. } => {
            using_expr(base, name);
            using_expr(lo, name);
            using_expr(hi, name);
        }
        Expr::StructLit { fields, .. } => {
            for (_, v) in fields {
                using_expr(v, name);
            }
        }
        Expr::Field { base, .. } => using_expr(base, name),
        Expr::MethodCall { recv, args, .. } => {
            using_expr(recv, name);
            for a in args {
                using_expr(a, name);
            }
        }
        Expr::Variant { args, .. } => match args {
            VariantArgs::None => {}
            VariantArgs::Tuple(a, _) => {
                for x in a {
                    using_expr(x, name);
                }
            }
            VariantArgs::Named(fs) => {
                for (_, v) in fs {
                    using_expr(v, name);
                }
            }
        },
    }
}

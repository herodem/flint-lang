//! Native compiler (`flint build`): turns a checked program into LLVM IR as
//! text (one `.ll` file per module), lets the installed `clang` compile every
//! module to an object file and links them into an executable.
//!
//! Builds are incremental. For every module `build/cache.txt` stores a hash of
//! its source, a hash of its public interface and the interface hashes of the
//! modules it `use`s at the time it was compiled. A module is compiled again
//! only when its source changed, its object file is missing, or a module it
//! uses changed its public interface.
//!
//! Only a small part of Flint is supported so far: functions without
//! parameters (`void fn`, and `i32 fn main()`), `print("text")`, calls of such
//! functions (also from other modules) and `return`. Everything else is
//! reported as "not yet supported by the native compiler".

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use crate::tables::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::ast::*;
use crate::error::{Diag, Span};
use crate::checker::{Info, Kept};
use crate::modules::{Project, SourceFile};
use crate::types::{fn_trait, parse_float_literal, parse_int_literal, Type};

/// Changes whenever the generated code changes, so old caches are not reused.
#[path = "sync_native.rs"]
mod sync_native;
#[path = "unwind_native.rs"]
mod unwind_native;
use crate::interp::ConstUse;
use unwind_native::{Cleanup, Unwind};
#[path = "deref_native.rs"]
mod deref_native;

const CODEGEN_VERSION: &str = "flint-native-90";

pub struct Options {
    /// Where the executable goes.
    pub output: PathBuf,
    /// Folder for `.ll`, `.o` and the cache.
    pub build_dir: PathBuf,
    /// The `clang` program to call.
    pub clang: String,
    /// `--release`: optimized code (`-O3`); otherwise a debug build (`-O0 -g`), quicker to compile.
    pub release: bool,
    /// `--target=...`: the target triple for clang (`x86_64-pc-windows-msvc`, `aarch64-linux-gnu`...).
    pub target: Option<String>,
    /// Extra linker inputs after the objects: `-L<dir>`, library files, `-l<name>`.
    pub link: Vec<String>,
    /// `#![noStd]` program: no C runtime and no C `main`; a small freestanding
    /// runtime (panics, `memcpy`...) and the linker script of the chip.
    pub no_std: bool,
    /// `linkerScript` of `[target]` in flint.toml (`-T`).
    pub linker_script: Option<PathBuf>,
    /// `flags` of `[target]` in flint.toml: clang options for the CPU (`-march=rv32imc`).
    pub target_flags: Vec<String>,
    /// `[windows] console = false` in flint.toml: a Windows program without a console window.
    pub no_console: bool,
    /// `[windows] icon` in flint.toml: the `.ico` file with the icon of a Windows program.
    pub icon: Option<PathBuf>,
    /// `flint test`: instead of `main` the program runs these functions, in threads
    /// (`flint_test_main` in the runtime).
    pub tests: Option<Vec<String>>,
}

impl Options {
    /// The sizes and alignments that depend on the target.
    fn layout(&self) -> crate::cfg::Layout {
        let from_flags = || self.target_flags.iter().find_map(|f| f.strip_prefix("--target="));
        crate::cfg::Layout::of(self.target.as_deref().or_else(from_flags))
    }

    /// The clang options for compiling one file.
    fn cflags(&self) -> Vec<String> {
        let mut v: Vec<String> = if self.release { vec!["-O3".into()] } else { vec!["-O0".into(), "-g".into()] };
        // every function and value in its own section: the linker leaves out the unused ones
        v.extend(["-ffunction-sections".into(), "-fdata-sections".into()]);
        if let Some(t) = &self.target {
            v.push(format!("--target={t}"));
        }
        v.extend(self.target_flags.iter().cloned());
        v
    }
}

/// What a build did (for messages and tests).
pub struct Report {
    pub compiled: Vec<String>,
    pub up_to_date: Vec<String>,
}

pub enum Failure {
    /// Errors in the program (shown like checker errors).
    Program(Vec<Diag>),
    /// clang missing or failing, files not writable.
    Tool(String),
}

/// FNV-1a, 64 bit: stable between runs and Rust versions (unlike `DefaultHasher`).
fn hash(text: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in CODEGEN_VERSION.bytes().chain([0]).chain(text.bytes()) {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// File name of a module in `build/`: `main`, `physics`, `game.physics`, `std.math`.
fn file_stem(module: &str) -> String {
    if module.is_empty() { "main".to_string() } else { module.replace("::", ".") }
}

/// Symbol of a Flint function in the object files. All get a `fl.` prefix so
/// they never clash with C functions (`puts`, `main`).
fn symbol(full: &str) -> String {
    format!("@\"fl.{full}\"")
}

fn unsupported(span: Span, what: &str) -> Diag {
    let mut d = Diag::new(span, format!("{what} is not yet supported by the native compiler"));
    d.label("not supported by `flint build` yet");
    d.help("so far `flint build` compiles numbers, `bool`, variables, operators, `if`, loops, `print`, functions, structs, tuples, arrays, slices, enums, Option, Result, generics and traits; use `flint run` for the rest");
    d
}

/// The module (index into `project.files`) of a byte offset.
fn module_of(project: &Project, offset: usize) -> usize {
    project.file_at(offset)
}

/// Checks the items that are not functions or structs: not supported yet.
fn check_items(program: &Program, project: &Project, mods: &HashSet<usize>) -> Vec<Diag> {
    let mut errs = Vec::new();
    // Only the main file and the modules it `use`s (directly or not) are
    // compiled; the built-in `Option` (no span) and the implicit `std::heap`
    // are left out while nothing uses them.
    let ours = |s: &Span| s.start < s.end && mods.contains(&module_of(project, s.start));
    for g in program.globals.iter().filter(|g| ours(&g.name.1)) {
        if g.ty.is_none() || g.value.is_none() {
            errs.push(unsupported(g.name.1.clone(), "this global"));
        }
    }
    errs
}

/// The kind of an integer type. `usize` and `isize` are laid out like the 64-bit types,
/// but they are types of their own: each may have its own `impl` of a trait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sg {
    I,
    U,
    Isize,
    Usize,
}

impl Sg {
    fn signed(self) -> bool {
        matches!(self, Sg::I | Sg::Isize)
    }
}

/// A type the native compiler can handle so far.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Ty {
    /// Integer: bits and its kind.
    Int(u32, Sg),
    F32,
    F64,
    Bool,
    /// `char`: a Unicode scalar value as `i32`.
    Char,
    Void,
    /// A (non-generic) struct, by full name.
    Struct(String),
    Tuple(Vec<Ty>),
    /// `T[N]`
    Array(Box<Ty>, u64),
    /// `T[]`: a pointer to the first element and the length (`{ ptr, i64 }`).
    Slice(Box<Ty>),
    /// An enum (with the type arguments of a generic enum such as `Option<T>`):
    /// the tag, then the data of every variant one after another.
    Enum(String, Vec<Ty>),
    /// `Result<T, E>`: `{ i1 ok, T, E }`.
    Result(Box<Ty>, Box<Ty>),
    /// The value of a number parameter (`N` in `Stack<T, i32 N>`); only in type arguments.
    Num(i128),
    /// A raw pointer `T*` (writable or not: the checker made sure it is used rightly).
    Ptr(Box<Ty>),
    /// `string`: read-only text, `{ ptr, i64 }` (bytes and length), never owns memory.
    Str,
    /// `mut Writer out` of `Printable::write`: the text being built (laid out like `String`).
    Writer,
    /// A function as a value (`i32 fn(i32)`): its address. Parameters, result, how the result
    /// comes back, whether it is a C function (`extern "C" i32 fn(i32)`, called the C way).
    Func(Vec<(Mode, Ty)>, Box<Ty>, Ret, bool),
}

/// The type of new text (`toString()`, `a + b`): known to the compiler by its name
/// (its memory is the one of a text of the C runtime: data, length, capacity).
const H_STRING: &str = "std::heap::String";

/// A type as text, for the names of generic instances (`Pair<i32,f64>`).
fn mangle(t: &Ty) -> String {
    match t {
        Ty::Int(b, s) => match s {
            Sg::I => format!("i{b}"),
            Sg::U => format!("u{b}"),
            Sg::Isize => "isize".into(),
            Sg::Usize => "usize".into(),
        },
        Ty::F32 => "f32".into(),
        Ty::F64 => "f64".into(),
        Ty::Bool => "bool".into(),
        Ty::Char => "char".into(),
        Ty::Void => "void".into(),
        Ty::Struct(n) => n.clone(),
        Ty::Tuple(ts) => format!("({})", ts.iter().map(mangle).collect::<Vec<_>>().join(",")),
        Ty::Array(e, n) => format!("{}[{n}]", mangle(e)),
        Ty::Slice(e) => format!("{}[]", mangle(e)),
        Ty::Enum(n, a) if a.is_empty() => n.clone(),
        Ty::Enum(n, a) => format!("{n}<{}>", a.iter().map(mangle).collect::<Vec<_>>().join(",")),
        Ty::Result(a, b) => format!("Result<{},{}>", mangle(a), mangle(b)),
        Ty::Num(v) => v.to_string(),
        Ty::Ptr(e) => format!("{}*", mangle(e)),
        Ty::Str => "string".into(),
        Ty::Writer => "Writer".into(),
        Ty::Func(ps, r, _, c) => format!("{}{} fn({})", if *c { "C " } else { "" }, mangle(r), ps.iter().map(|(m, t)| format!("{m:?} {}", mangle(t))).collect::<Vec<_>>().join(",")),
    }
}

/// A type as the checker writes it (a pointer or a borrow only as `*T`, which is
/// all that is known here; see `plain_text`).
fn type_text(t: &Ty) -> String {
    let list = |ts: &[Ty]| ts.iter().map(type_text).collect::<Vec<_>>().join(", ");
    match t {
        Ty::Tuple(ts) => format!("({})", list(ts)),
        // (`*i32[3]` would be a pointer to an array)
        Ty::Array(e, n) if matches!(**e, Ty::Ptr(_)) => format!("({})[{n}]", type_text(e)),
        Ty::Array(e, n) => format!("{}[{n}]", type_text(e)),
        Ty::Slice(e) => format!("{}[]", type_text(e)),
        Ty::Enum(n, a) if !a.is_empty() => format!("{n}<{}>", list(a)),
        Ty::Result(a, b) => format!("Result<{}, {}>", type_text(a), type_text(b)),
        Ty::Ptr(e) => format!("*{}", type_text(e)),
        Ty::Func(ps, r, _, c) => {
            let ps: Vec<String> = ps
                .iter()
                .map(|(m, t)| match m {
                    Mode::Read => type_text(t),
                    Mode::Mut => format!("mut {}", type_text(t)),
                    Mode::Own => format!("own {}", type_text(t)),
                })
                .collect();
            format!("{}{} fn({})", if *c { "extern \"C\" " } else { "" }, type_text(r), ps.join(", "))
        }
        _ => mangle(t),
    }
}

/// `Shape::make` of a call `Shape::make(x)`, where `make` is a function, not a variant.
fn enum_fn_path(ty: &Spanned<String>, targs: &[Spanned<TypeExpr>], name: &Spanned<String>, span: &Span) -> Spanned<Expr> {
    (Expr::Path { ty: ty.clone(), targs: targs.to_vec(), name: name.clone(), fn_targs: Vec::new() }, span.clone())
}

/// The text of a type in the form both `type_text` and the checker's text have: without
/// spaces, every pointer and borrow as `*`.
fn plain_text(text: &str) -> String {
    plain_marks(text).replace(' ', "")
}

/// `plain_text` with the spaces, which end a word (`T fn(i32)`).
fn plain_marks(text: &str) -> String {
    text.replace("&mut ", "*").replace("*mut ", "*").replace("*const ", "*").replace("* mut ", "*").replace("* const ", "*").replace('&', "*")
}

/// Whether the type arguments `text` (`G<bool>`) are a case of `pattern` (`G<T>`), where
/// the names in `params` stand for any type or number (the same everywhere).
/// Gives what they stand for. `short`: types are compared without their module (`std::heap::List` as `List`).
pub fn fits_pattern(pattern: &str, text: &str, params: &[String], short: bool) -> Option<Vec<(String, String)>> {
    /// Words (with `std::heap::`, unless `short`) and single signs.
    fn tokens(s: &str, short: bool) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut word = false;
        for c in s.replace("::", "\u{1}").chars() {
            let part = c.is_alphanumeric() || c == '_' || c == crate::types::TRAIT_MARK || c == crate::same_names::SAME_MARK || c == '\u{1}' && !short;
            match (part, word, out.last_mut()) {
                (true, true, Some(w)) => w.push(c),
                // (what stands before `::` is left out)
                (false, true, _) if c == '\u{1}' => drop(out.pop()),
                _ if c == ' ' || c == '\u{1}' => {}
                _ => out.push(c.to_string()),
            }
            word = part;
        }
        out
    }
    fn go<'a>(p: &'a [String], t: &'a [String], params: &[String], bound: &mut Vec<(&'a str, &'a [String])>) -> bool {
        let Some(first) = p.first() else { return t.is_empty() };
        if !params.contains(first) {
            return t.first() == Some(first) && go(&p[1..], &t[1..], params, bound);
        }
        if let Some((_, v)) = bound.iter().find(|(n, _)| n == first) {
            let v = *v;
            return t.starts_with(v) && go(&p[1..], &t[v.len()..], params, bound);
        }
        let mut depth = 0i32;
        for (i, x) in t.iter().enumerate() {
            match x.as_str() {
                "<" | "(" | "[" => depth += 1,
                ">" | ")" | "]" => depth -= 1,
                "," if depth == 0 => return false,
                _ => {}
            }
            if depth < 0 {
                return false;
            }
            if depth == 0 {
                bound.push((first, &t[..=i]));
                if go(&p[1..], &t[i + 1..], params, bound) {
                    return true;
                }
                bound.pop();
            }
        }
        false
    }
    let (p, t) = (tokens(pattern, short), tokens(text, short));
    let mut bound = Vec::new();
    go(&p, &t, params, &mut bound).then(|| bound.into_iter().map(|(n, v)| (n.to_string(), v.concat().replace(',', ", ").replace('\u{1}', "::"))).collect())
}

/// `text` with the name `from` replaced by `to` where it stands as a whole word.
fn replace_word(text: &str, from: &str, to: &str) -> String {
    replace_words(text, |w| (w == from).then(|| to.to_string()))
}

/// `text` with the words replaced for which `to` gives something, all at once.
pub fn replace_words(text: &str, to: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut word = String::new();
    for c in text.chars().chain(std::iter::once('\0')) {
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
            continue;
        }
        match to(&word) {
            Some(t) if !word.is_empty() => out.push_str(&t),
            _ => out.push_str(&word),
        }
        word.clear();
        if c != '\0' {
            out.push(c);
        }
    }
    out
}

/// Generic code (a function, a method of a generic `impl`, a default method
/// of a trait): compiled for every combination of types it is used with.
struct GenFn {
    func: Func,
    /// Type and number parameters (of the `impl`, then of the function).
    params: Vec<String>,
    /// The type of `this`/`Self` as written (`Pair<A, B>`, `Self`).
    owner: Option<TypeExpr>,
    receiver: Option<Mode>,
}

/// A lambda that uses variables of the function around it. Its value is a struct
/// with what it keeps, one field for every variable.
#[derive(Clone)]
struct ClosureDef {
    /// The function with its body; the address of the closure is its first argument.
    symbol: String,
    sig: Sig,
    captures: Vec<(String, Ty, Kept)>,
    /// It is called only once: the call takes what it keeps.
    once: bool,
}

const I32: Ty = Ty::Int(32, Sg::I);
const I64: Ty = Ty::Int(64, Sg::I);
const USIZE: Ty = Ty::Int(64, Sg::Usize);

impl Ty {
    fn prim(name: &str) -> Option<Ty> {
        Some(match name {
            "i8" => Ty::Int(8, Sg::I),
            "i16" => Ty::Int(16, Sg::I),
            "i32" => Ty::Int(32, Sg::I),
            "i64" => Ty::Int(64, Sg::I),
            "isize" => Ty::Int(64, Sg::Isize),
            "u8" => Ty::Int(8, Sg::U),
            "u16" => Ty::Int(16, Sg::U),
            "u32" => Ty::Int(32, Sg::U),
            "u64" => Ty::Int(64, Sg::U),
            "usize" => USIZE,
            "i128" => Ty::Int(128, Sg::I),
            "u128" => Ty::Int(128, Sg::U),
            "f32" => Ty::F32,
            "f64" => Ty::F64,
            "bool" => Ty::Bool,
            "char" => Ty::Char,
            "void" => Ty::Void,
            "string" => Ty::Str,
            _ => return None,
        })
    }
    fn from_type(t: Type) -> Option<Ty> {
        Ty::prim(&t.to_string())
    }
    fn is_float(&self) -> bool {
        matches!(self, Ty::F32 | Ty::F64)
    }
    /// Kept in memory: an expression of this type gives the address of the value.
    fn is_mem(&self) -> bool {
        matches!(self, Ty::Struct(_) | Ty::Tuple(_) | Ty::Array(..) | Ty::Enum(..) | Ty::Result(..) | Ty::Writer)
    }
}

/// What all modules share: the structs and the signatures of all functions.
struct Ctx {
    /// Struct name (or instance name `Pair<i32,f64>`) → (`copy struct`, fields in order).
    structs: RefCell<HashMap<String, (bool, Vec<(String, Ty)>)>>,
    /// The closures by the name of their struct type.
    closures: RefCell<HashMap<String, ClosureDef>>,
    /// Fields that keep a borrow (`&'a Player p;`): stored as the address.
    borrow_fields: HashSet<(String, String)>,
    /// Unions (without type arguments).
    unions: HashSet<String>,
    /// Structs with `impl NoDrop` (without type arguments).
    no_drop: HashSet<String>,
    /// The sizes and alignments that depend on the target.
    target: crate::cfg::Layout,
    /// How functions are left after a panic.
    unwind: Unwind,
    /// `#![noStd]`: no heap, so a `Writer` sends its text on piece by piece (`writerTo`).
    no_std: bool,
    /// Structs marked `#[packed]` (without type arguments).
    packed: HashSet<String>,
    /// `#[align(N)]` of structs and enums (without type arguments).
    aligned: HashMap<String, u64>,
    /// Spans of variant data types that keep a borrow.
    borrow_types: HashSet<(usize, usize)>,
    /// Generic structs by name.
    gstructs: HashMap<String, StructDecl>,
    /// Instance name → (generic struct, type arguments).
    insts: RefCell<HashMap<String, (String, Vec<Ty>)>>,
    /// Generic code by name (`max`, `Pair::getFirst`, `Shape::describe`).
    gfns: HashMap<String, GenFn>,
    /// `Circle::describe` → `Named::describe`: methods that use a trait's default body.
    defaults: HashMap<String, String>,
    /// The targets of impls for every slice as written (`T[]` of `impl<T> X for T[]`).
    slice_owners: Vec<String>,
    /// The tuple types of impls: as written, the impl's parameters and the type.
    tuple_owners: Vec<(String, Vec<String>, TypeExpr)>,
    /// Methods of impls (`i32::twice`) and functions of generated files → the module (file) they are in.
    builtin_impls: HashMap<String, usize>,
    /// Methods that are default bodies of generic traits → the impl's parameters, its
    /// target and what the trait's parameters stand for
    /// (`impl<T> Convert<T> for Wrap<T>`).
    trait_args: HashMap<String, (Vec<String>, TypeExpr, Vec<(String, TypeExpr)>)>,
    /// `type Output;`: the associated types of each trait.
    trait_assoc: HashMap<String, Vec<String>>,
    /// Traits with a blanket impl (`impl<I> IntoIterator for I`) and its type parameter.
    blanket_owners: HashMap<String, String>,
    /// The enums `has_trait` is looking into.
    open_traits: RefCell<Vec<(Ty, String)>>,
    /// Trait → the parameters, the target and the `where` clauses of each of its impls.
    trait_impls: HashMap<String, Vec<(Vec<String>, TypeExpr, Vec<WhereClause>)>>,
    /// `trait DerefMut : Deref`: the supertraits of each trait.
    trait_supers: HashMap<String, Vec<String>>,
    /// (type, trait, name) → the impl's parameters, its target and the type (`type Output = Vec2;`).
    /// (type, trait, name) → for each impl: its type parameters, its target,
    /// the associated type and the trait's arguments (`Mul<f64>`: `[f64]`).
    /// and its `where` clauses (`type Item = I::Item;` needs them).
    impl_assoc: HashMap<(String, String, String), Vec<(Vec<String>, TypeExpr, TypeExpr, Vec<TypeExpr>, Vec<WhereClause>)>>,
    /// Enum name → its declaration, its tag type and the tag of every variant.
    enums: HashMap<String, (EnumDecl, Ty, Vec<i128>)>,
    fns: HashMap<String, Sig>,
    /// `extern "C"` functions: full Flint name → C name.
    c_fns: HashMap<String, String>,
    /// `extern "C"` functions with `...` (`printf`).
    c_variadic: HashSet<String>,
    /// Structs (or generic structs) with `impl Drop`.
    drop_types: HashSet<String>,
    /// Types with `impl Clone`: `x.copy()` calls it.
    clone_types: HashSet<String>,
    /// `const`/`static` by full name: type and the file it is in.
    globals: HashMap<String, (Ty, usize)>,
    /// Values of whole-number constants (for array lengths `i32[MAX]`).
    consts: HashMap<String, i128>,
    /// `type Name = Target;`
    aliases: HashMap<String, TypeExpr>,
}

/// The value of a whole-number constant expression (`64`, `MAX * 2`), if it is one.
fn const_int(e: &Expr, consts: &HashMap<String, i128>) -> Option<i128> {
    match e {
        Expr::Int(t) => parse_int_literal(t).map(|v| v as i128),
        Expr::Var(n) => consts.get(n).copied(),
        Expr::Unary(UnOp::Neg, x) => Some(-const_int(&x.0, consts)?),
        // the bits are cut to the type's width where the value is used
        Expr::Unary(UnOp::Not, x) => Some(!const_int(&x.0, consts)?),
        Expr::Cast { inner, .. } => const_int(&inner.0, consts),
        Expr::Binary(a, op, b) => {
            let (x, y) = (const_int(&a.0, consts)?, const_int(&b.0, consts)?);
            match op {
                BinOp::Add => x.checked_add(y),
                BinOp::Sub => x.checked_sub(y),
                BinOp::Mul => x.checked_mul(y),
                BinOp::Div => x.checked_div(y),
                BinOp::Rem => x.checked_rem(y),
                BinOp::BitAnd => Some(x & y),
                BinOp::BitOr => Some(x | y),
                BinOp::BitXor => Some(x ^ y),
                BinOp::Shl if (0..64).contains(&y) => x.checked_shl(y as u32),
                BinOp::Shr if x >= 0 && (0..64).contains(&y) => Some(x >> y),
                _ => None,
            }
        }
        _ => None,
    }
}

/// What `P.x` is written as, for a global `P` given by a struct literal.
fn const_field<'d>(e: &'d Spanned<Expr>, decls: &HashMap<&str, &'d GlobalDecl>, depth: u32) -> Option<&'d Spanned<Expr>> {
    match &e.0 {
        Expr::Var(n) if depth < 64 => const_field(decls.get(n.as_str())?.value.as_ref()?, decls, depth + 1),
        Expr::Field { base, field } => match &const_field(base, decls, depth)?.0 {
            Expr::StructLit { fields, .. } => const_field(&fields.iter().find(|(f, _)| f.0 == field.0)?.1, decls, depth),
            Expr::Tuple(items) => const_field(items.get(field.0.parse::<usize>().ok()?)?, decls, depth),
            _ => None,
        },
        _ => Some(e),
    }
}

/// An LLVM constant (type and value) made of these parts one after another.
fn const_struct(parts: &[(String, String)], packed: bool) -> (String, String) {
    let types: Vec<&str> = parts.iter().map(|p| p.0.as_str()).collect();
    let values: Vec<String> = parts.iter().map(|(t, v)| format!("{t} {v}")).collect();
    let (open, close) = if packed { ("<{", "}>") } else { ("{", "}") };
    (format!("{open} {} {close}", types.join(", ")), format!("{open} {} {close}", values.join(", ")))
}

/// An LLVM constant array. Unions with different fields set have different types,
/// so their values lie one after another in a struct.
fn const_array(items: &[(String, String)], elem: &str) -> (String, String) {
    if items.iter().any(|i| i.0 != items[0].0) {
        return const_struct(items, false);
    }
    let t = items.first().map_or(elem, |i| i.0.as_str());
    let values: Vec<String> = items.iter().map(|(t, v)| format!("{t} {v}")).collect();
    (format!("[{} x {t}]", items.len()), format!("[{}]", values.join(", ")))
}

/// Size and alignment of the LLVM type `t` as LLVM lays it out for the target.
fn ll_layout(t: &str, target: &crate::cfg::Layout) -> (u64, u64) {
    fn part(t: &mut &str, target: &crate::cfg::Layout) -> (u64, u64) {
        let packed = t.starts_with("<{");
        if packed || t.starts_with('{') {
            *t = &t[if packed { 2 } else { 1 }..];
            let (mut size, mut align) = (0u64, 1);
            loop {
                *t = t.trim_start_matches([' ', ',']);
                if let Some(rest) = t.strip_prefix('}') {
                    *t = if packed { &rest[1..] } else { rest };
                    return (size.next_multiple_of(align), align);
                }
                let (s, a) = part(t, target);
                let a = if packed { 1 } else { a };
                size = size.next_multiple_of(a) + s;
                align = align.max(a);
            }
        }
        if t.starts_with(['[', '<']) {
            let vector = t.starts_with('<');
            let (n, rest) = t[1..].split_once(" x ").expect("an array type");
            let n: u64 = n.parse().expect("the length of an array");
            *t = rest;
            let (s, a) = part(t, target);
            *t = &t[1..];
            return if vector { (n * s, n * s) } else { (n * s, a) };
        }
        let end = t.find([' ', ',', '}', ']', '>']).unwrap_or(t.len());
        let word = &t[..end];
        *t = &t[end..];
        let n = match word {
            "float" => 4,
            "double" => return (8, target.f64_align),
            "i64" => return (8, target.i64_align),
            "i128" => return (16, target.i128_align),
            "ptr" => target.ptr,
            _ => word[1..].parse::<u64>().expect("an integer type").div_ceil(8).next_power_of_two(),
        };
        (n, n)
    }
    part(&mut &*t, target)
}

/// The sizes of types for the interpreter (`mem::sizeOf<T>()`, also in constants): the
/// same as in the compiled program for the target.
pub struct TypeSizes {
    ctx: Ctx,
}

impl TypeSizes {
    pub fn new(program: &Program, info: &Info) -> TypeSizes {
        // (which file a type comes from makes no difference here)
        let whole = SourceFile { name: String::new(), path: PathBuf::new(), module: String::new(), src: String::new(), base: 0, origin: None };
        let project = Project { files: vec![whole], links: Vec::new(), names: Vec::new(), regions: Vec::new() };
        TypeSizes { ctx: program_ctx(program, &project, info, &HashSet::from_iter([0]), &mut Vec::new()) }
    }

    /// The size of the type with this name at run time (`Checker::rt_full_name`, `type_text`).
    pub fn size_of(&self, name: &str) -> Option<u64> {
        let t = self.named(name)?;
        Some(ll_layout(&self.ctx.ll_field(&t), &self.ctx.target).0)
    }

    /// Whether the type with this name has the trait (`if const (T : Trait)`).
    pub fn has_trait(&self, name: &str, tr: &str) -> bool {
        self.named(name).is_some_and(|t| self.ctx.has_trait(&t, tr))
    }

    fn named(&self, name: &str) -> Option<Ty> {
        let name = name.trim();
        // Where the signs outside of all brackets are.
        let mut depth = 0;
        let mut top = Vec::new();
        for (i, c) in name.char_indices() {
            if depth == 0 {
                top.push(i);
            }
            match c {
                '<' | '(' | '[' => depth += 1,
                '>' | ')' | ']' => depth -= 1,
                _ => {}
            }
        }
        let list = |text: &str| -> Option<Vec<Ty>> {
            let mut parts = vec![String::new()];
            let mut depth = 0;
            for c in text.chars() {
                match c {
                    '<' | '(' | '[' => depth += 1,
                    '>' | ')' | ']' => depth -= 1,
                    _ => {}
                }
                if c == ',' && depth == 0 { parts.push(String::new()) } else { parts.last_mut()?.push(c) }
            }
            parts.iter().filter(|p| !p.trim().is_empty()).map(|p| p.trim().parse().map(Ty::Num).ok().or_else(|| self.named(p))).collect()
        };
        let address = || Ty::Ptr(Box::new(Ty::Void));
        // (what a closure keeps is not in this name)
        if name.starts_with("closure ") {
            return None;
        }
        let last = *top.last()?;
        if name.ends_with(')') && top.iter().any(|&i| name[i..].starts_with(" fn(")) {
            return Some(address());
        }
        if let Some(to) = ["*const ", "*mut ", "* const ", "* mut ", "&mut ", "&", "*"].iter().find_map(|m| name.strip_prefix(m)) {
            // A pointer to a slice is the slice itself; a borrow knows what it lends
            // (`&&i32` and `Option<&i32>` are written as the number).
            return Some(match self.named(to) {
                Some(t @ Ty::Slice(_)) => t,
                Some(t) if name.starts_with('&') => Ty::Ptr(Box::new(t)),
                _ => address(),
            });
        }
        // A borrow for changing (`mut Player`).
        if let Some(to) = name.strip_prefix("mut ") {
            return Some(self.named(to).map_or_else(address, |t| Ty::Ptr(Box::new(t))));
        }
        let inside = || &name[last + 1..name.len() - 1];
        if name.ends_with(']') {
            let elem = self.named(&name[..last])?;
            let n = inside();
            return Some(if n.is_empty() { Ty::Slice(Box::new(elem)) } else { Ty::Array(Box::new(elem), n.parse().ok()?) });
        }
        if name.starts_with('(') && name.ends_with(')') && last == 0 {
            let mut parts = list(inside())?;
            // `(*mut i32)`: only brackets around the type
            return if parts.len() == 1 && !name.ends_with(",)") { parts.pop() } else { Some(Ty::Tuple(parts)) };
        }
        if name.ends_with('>') {
            let (base, mut args) = (&name[..last], list(inside())?);
            if base == "Result" && args.len() == 2 {
                let err = args.pop()?;
                return Some(Ty::Result(Box::new(args.pop()?), Box::new(err)));
            }
            if self.ctx.gstructs.contains_key(base) {
                return self.ctx.instance(base, args);
            }
            let (decl, ..) = self.ctx.enums.get(base)?;
            return (decl.generics.len() == args.len()).then(|| Ty::Enum(base.to_string(), args));
        }
        self.ctx.ty_of(&TypeExpr::Named { name: name.to_string(), mark: Mode::Read, legacy: None })
    }
}

/// One variant of an enum as laid out in memory.
struct VariantLayout {
    name: String,
    tag: i128,
    /// Index of its first data field in the LLVM struct.
    first: usize,
    /// Its data: field name (`None` for `Circle(f64)`) and type.
    fields: Vec<(Option<String>, Ty)>,
}

impl Ctx {
    /// The LLVM type of a value kept in a variable or field.
    fn ll(&self, t: &Ty) -> String {
        match t {
            Ty::Int(b, _) => format!("i{b}"),
            Ty::F32 => "float".into(),
            Ty::F64 => "double".into(),
            Ty::Bool => "i1".into(),
            Ty::Char => "i32".into(),
            Ty::Void => "void".into(),
            Ty::Str => "{ ptr, i64 }".into(),
            Ty::Writer => "{ ptr, i64, i64 }".into(),
            Ty::Func(..) => "ptr".into(),
            // A union: empty arrays give it the alignment of every field, then its bytes.
            Ty::Struct(n) if self.is_union(n) => {
                let packed = self.packed.contains(&self.template(n));
                let mut parts: Vec<String> = Vec::new();
                let (mut size, mut align) = (0, 1);
                for (_, t) in self.sfields(n) {
                    let t = self.ll_field(&t);
                    let (s, a) = ll_layout(&t, &self.target);
                    size = size.max(s);
                    if !packed {
                        align = align.max(a);
                        parts.push(format!("[0 x {t}]"));
                    }
                }
                parts.push(format!("[{} x i8]", size.next_multiple_of(align)));
                parts.extend(self.align_mark(&self.template(n)));
                if packed { format!("<{{ {} }}>", parts.join(", ")) } else { format!("{{ {} }}", parts.join(", ")) }
            }
            Ty::Struct(n) => {
                let mut fields: Vec<String> = self.sfields(n).iter().map(|(_, t)| self.ll_field(t)).collect();
                fields.extend(self.align_mark(&self.template(n)));
                if self.packed.contains(&self.template(n)) {
                    return format!("<{{ {} }}>", fields.join(", "));
                }
                format!("{{ {} }}", fields.join(", "))
            }
            Ty::Tuple(items) => {
                let items: Vec<String> = items.iter().map(|t| self.ll_field(t)).collect();
                format!("{{ {} }}", items.join(", "))
            }
            Ty::Array(e, n) => format!("[{n} x {}]", self.ll_field(e)),
            Ty::Slice(_) => "{ ptr, i64 }".into(),
            Ty::Enum(..) => {
                let (tag, vs) = self.layout(t);
                let mut parts = vec![self.ll(&tag)];
                for v in &vs {
                    parts.extend(v.fields.iter().map(|(_, t)| self.ll_field(t)));
                }
                if let Ty::Enum(n, _) = t {
                    parts.extend(self.align_mark(n));
                }
                format!("{{ {} }}", parts.join(", "))
            }
            Ty::Result(ok, err) => format!("{{ i1, {}, {} }}", self.ll_field(ok), self.ll_field(err)),
            Ty::Num(_) => "i64".into(),
            // `&T[]`: the slice itself.
            Ty::Ptr(e) if matches!(**e, Ty::Slice(_)) => self.ll(e),
            Ty::Ptr(_) => "ptr".into(),
        }
    }

    fn is_union(&self, n: &str) -> bool {
        !self.unions.is_empty() && self.unions.contains(&self.template(n))
    }

    /// Whether the fields of the struct are never cleaned up (`union`, `impl NoDrop`).
    fn keeps_fields(&self, n: &str) -> bool {
        let t = self.template(n);
        self.unions.contains(&t) || self.no_drop.contains(&t)
    }

    /// `#[align(N)]`: an empty array of vectors of `N` bytes as the last part. It
    /// takes no room, but LLVM then places the whole value (in a variable, a
    /// field, an array) at a multiple of `N` and rounds its size up.
    fn align_mark(&self, name: &str) -> Option<String> {
        self.aligned.get(name).map(|n| format!("[0 x <{n} x i8>]"))
    }

    /// `std::heapless::String<N>`: its capacity `N`.
    fn fixed_string(&self, t: &Ty) -> Option<u64> {
        let Ty::Struct(n) = t else { return None };
        let insts = self.insts.borrow();
        let (g, args) = insts.get(n)?;
        match (g.as_str(), args.first()) {
            ("std::heapless::String", Some(Ty::Num(v))) => Some(*v as u64),
            _ => None,
        }
    }

    /// The template of a struct instance (`Pair` for `Pair<i32,f64>`), or the struct itself.
    fn template(&self, n: &str) -> String {
        self.insts.borrow().get(n).map(|i| i.0.clone()).unwrap_or_else(|| n.to_string())
    }

    /// Whether a value of this type owns something to clean up (heap memory or `impl Drop`).
    fn needs_drop(&self, t: &Ty) -> bool {
        match t {
            Ty::Struct(n) => {
                if self.drop_types.contains(&self.template(n)) {
                    return true;
                }
                !self.keeps_fields(n) && self.sfields(n).iter().any(|(_, t)| self.needs_drop(t))
            }
            Ty::Tuple(items) => items.iter().any(|t| self.needs_drop(t)),
            Ty::Array(e, _) => self.needs_drop(e),
            Ty::Result(a, b) => self.needs_drop(a) || self.needs_drop(b),
            Ty::Enum(..) => self.layout(t).1.iter().any(|v| v.fields.iter().any(|(_, t)| self.needs_drop(t))),
            // (without the heap it owns nothing)
            Ty::Writer => !self.no_std,
            _ => false,
        }
    }

    /// Whether the type has its own `impl Clone`.
    fn clones_itself(&self, t: &Ty) -> bool {
        match t {
            Ty::Struct(n) => self.clone_types.contains(&self.template(n)),
            Ty::Enum(n, _) => self.clone_types.contains(n),
            _ => false,
        }
    }

    /// Whether copying a value of this type runs any code (`impl Clone`).
    fn needs_clone(&self, t: &Ty) -> bool {
        self.clones_itself(t)
            || match t {
                Ty::Struct(n) => !self.is_union(n) && self.sfields(n).iter().any(|(_, t)| self.needs_clone(t)),
                Ty::Tuple(items) => items.iter().any(|t| self.needs_clone(t)),
                Ty::Array(e, _) => self.needs_clone(e),
                Ty::Result(a, b) => self.needs_clone(a) || self.needs_clone(b),
                Ty::Enum(..) => self.layout(t).1.iter().any(|v| v.fields.iter().any(|(_, t)| self.needs_clone(t))),
                _ => false,
            }
    }

    /// How a function with this result type gives it back.
    fn ret_how(&self, ret: &Ty, mark: Mode) -> Ret {
        if !ret.is_mem() && mark == Mode::Mut && !matches!(ret, Ty::Void | Ty::Slice(_)) {
            // `mut i32 fn`: the address of the number. (A slice already is one:
            // its value is given back, also for `mut T[] fn`.)
            Ret::Borrow
        } else if !ret.is_mem() {
            Ret::Value
        } else if mark == Mode::Own || (self.is_copy(ret) && mark != Mode::Mut) {
            Ret::Sret
        } else {
            Ret::Borrow
        }
    }

    /// A part of a larger value (`void` takes no room).
    fn ll_field(&self, t: &Ty) -> String {
        if *t == Ty::Void { "{}".into() } else { self.ll(t) }
    }

    /// The type of data in a variant: data that keeps a borrow (`&'a mut Player`) is an address.
    fn data_ty(&self, t: &Spanned<TypeExpr>, env: &[(String, Ty)]) -> Ty {
        let ty = self.ty_in(&t.0, env).unwrap_or(Ty::Void);
        if self.borrow_types.contains(&(t.1.start, t.1.end)) {
            Ty::Ptr(Box::new(ty))
        } else {
            ty
        }
    }

    /// The type a field is stored as: a field that keeps a borrow holds the address.
    fn field_ty(&self, sname: &str, field: &str, t: Ty) -> Ty {
        if self.borrow_fields.contains(&(sname.to_string(), field.to_string())) {
            Ty::Ptr(Box::new(t))
        } else {
            t
        }
    }

    /// Whether `field` of struct (or instance) `sname` keeps a borrow.
    fn is_borrow_field(&self, sname: &str, field: &str) -> bool {
        let base = match self.insts.borrow().get(sname) {
            Some((g, _)) => g.clone(),
            None => sname.to_string(),
        };
        self.borrow_fields.contains(&(base, field.to_string()))
    }

    /// The fields of a struct (or struct instance).
    /// How a function value or a closure is called.
    fn sig_of(&self, t: &Ty) -> Option<Sig> {
        match t {
            Ty::Func(ps, r, how, c) => Some(Sig { ret: (**r).clone(), how: *how, params: ps.clone(), c: *c, track: None, req_only: false }),
            Ty::Struct(n) => self.closures.borrow().get(n).map(|c| c.sig.clone()),
            _ => None,
        }
    }

    fn sfields(&self, n: &str) -> Vec<(String, Ty)> {
        self.structs.borrow().get(n).map(|s| s.1.clone()).unwrap_or_default()
    }

    fn has_struct(&self, n: &str) -> bool {
        self.structs.borrow().contains_key(n)
    }

    /// The struct type `name<args>` of a generic struct (made when first used).
    fn instance(&self, name: &str, args: Vec<Ty>) -> Option<Ty> {
        let decl = self.gstructs.get(name)?;
        if decl.generics.len() != args.len() {
            return None;
        }
        let inst = format!("{name}<{}>", args.iter().map(mangle).collect::<Vec<_>>().join(","));
        if !self.has_struct(&inst) {
            let env: Vec<(String, Ty)> = decl.generics.iter().map(|g| g.name.0.clone()).zip(args.iter().cloned()).collect();
            // (a field `Option<W::Error>` with `where W : Write`)
            let env = self.add_assoc(&decl.wheres, env);
            let fields: Vec<(String, Ty)> = decl.fields.iter().map(|f| self.ty_in(&f.ty.0, &env).map(|t| (f.name.0.clone(), self.field_ty(name, &f.name.0, t)))).collect::<Option<_>>()?;
            self.structs.borrow_mut().insert(inst.clone(), (decl.copy, fields));
            self.insts.borrow_mut().insert(inst.clone(), (name.to_string(), args));
        }
        Some(Ty::Struct(inst))
    }

    /// The tag type and the variants of an enum type.
    fn layout(&self, t: &Ty) -> (Ty, Vec<VariantLayout>) {
        let Ty::Enum(name, args) = t else { unreachable!("an enum") };
        let (decl, tag, values) = &self.enums[name];
        let env: Vec<(String, Ty)> = decl.generics.iter().map(|g| g.name.0.clone()).zip(args.iter().cloned()).collect();
        let env = self.add_assoc(&decl.wheres, env);
        let mut first = 1;
        let mut out = Vec::new();
        for (i, v) in decl.variants.iter().enumerate() {
            let fields: Vec<(Option<String>, Ty)> = match &v.data {
                VariantData::None => Vec::new(),
                VariantData::Tuple(ts) => ts.iter().map(|t| (None, self.data_ty(t, &env))).collect(),
                VariantData::Named(fs) => fs.iter().map(|f| (Some(f.name.0.clone()), self.data_ty(&f.ty, &env))).collect(),
            };
            let n = fields.len();
            out.push(VariantLayout { name: v.name.0.clone(), tag: values.get(i).copied().unwrap_or(i as i128), first, fields });
            first += n;
        }
        (tag.clone(), out)
    }

    fn has_data(&self, name: &str) -> bool {
        self.enums[name].0.variants.iter().any(|v| !matches!(v.data, VariantData::None))
    }
    /// The LLVM type of an expression's result (memory values are addresses).
    fn val_ll(&self, t: &Ty) -> String {
        if t.is_mem() { "ptr".into() } else { self.ll(t) }
    }
    /// Whether the type has a trait that types get with `impl` (as `types::implements` in
    /// the checker, which does not know the types of the instances made here).
    fn has_trait(&self, t: &Ty, tr: &str) -> bool {
        let by_impl = self.trait_impls.get(tr).into_iter().flatten().any(|(params, target, wheres)| {
            let mut env = Vec::new();
            unify(self, target, t, params, &mut env);
            if self.ty_in(target, &env).as_ref() != Some(t) {
                return false;
            }
            let env = self.add_assoc(wheres, env);
            wheres.iter().all(|w| {
                // (a parameter of the trait's arguments can be anything)
                let Some((_, a)) = env.iter().find(|(n, _)| *n == w.param.0) else { return true };
                w.traits.iter().all(|b| self.has_trait(a, &b.0))
            })
        });
        if by_impl {
            return true;
        }
        let parts = |f: &dyn Fn(&Ty) -> bool| match t {
            Ty::Tuple(ts) => ts.iter().all(f),
            Ty::Array(e, _) | Ty::Slice(e) => f(e),
            Ty::Enum(..) => {
                // (an enum inside itself decides nothing new)
                let at = (t.clone(), tr.to_string());
                if self.open_traits.borrow().contains(&at) {
                    return true;
                }
                self.open_traits.borrow_mut().push(at);
                let has = self.layout(t).1.iter().all(|v| v.fields.iter().all(|(_, t)| f(t)));
                self.open_traits.borrow_mut().pop();
                has
            }
            _ => false,
        };
        let number = matches!(t, Ty::Int(..) | Ty::F32 | Ty::F64);
        match tr {
            "std::core::Printable" => number || matches!(t, Ty::Bool | Ty::Char | Ty::Str) || matches!(t, Ty::Ptr(e) if self.has_trait(e, tr)) || parts(&|t| self.has_trait(t, tr)),
            "std::core::Equatable" => number || matches!(t, Ty::Bool | Ty::Char | Ty::Str | Ty::Ptr(_)) || parts(&|t| self.has_trait(t, tr)),
            "std::core::Comparable" => number || matches!(t, Ty::Char | Ty::Str),
            "std::core::Copy" => !matches!(t, Ty::Ptr(_) | Ty::Slice(_) | Ty::Writer) && self.is_copy(t),
            "std::core::Clone" => self.is_cloned(t),
            "std::core::Enum" => matches!(t, Ty::Enum(n, _) if !self.has_data(n)),
            crate::types::STATIC | crate::types::SEND | crate::types::SYNC => true,
            _ => {
                let of = match t {
                    Ty::Int(_, s) => if s.signed() { crate::types::Type::I32 } else { crate::types::Type::U32 },
                    Ty::F32 | Ty::F64 => crate::types::Type::F64,
                    Ty::Bool => crate::types::Type::Bool,
                    _ => return false,
                };
                crate::types::builtin_op_trait(of, tr)
            }
        }
    }

    /// `Clone`: from `impl Clone`, or because all parts have it and there is no `Drop`.
    fn is_cloned(&self, t: &Ty) -> bool {
        const CLONE: &str = "std::core::Clone";
        match t {
            Ty::Struct(n) => {
                let base = self.template(n);
                if self.clone_types.contains(&base) {
                    return self.trait_impls.get(CLONE).into_iter().flatten().any(|(params, target, wheres)| {
                        let mut env = Vec::new();
                        unify(self, target, t, params, &mut env);
                        self.ty_in(target, &env).as_ref() == Some(t) && wheres.iter().all(|w| env.iter().find(|(n, _)| *n == w.param.0).is_none_or(|(_, a)| w.traits.iter().all(|b| self.has_trait(a, &b.0))))
                    });
                }
                !self.drop_types.contains(&base) && self.sfields(n).iter().all(|(_, f)| self.is_cloned(f))
            }
            Ty::Enum(..) => self.layout(t).1.iter().all(|v| v.fields.iter().all(|(_, f)| self.is_cloned(f))),
            Ty::Tuple(ts) => ts.iter().all(|t| self.is_cloned(t)),
            Ty::Array(e, _) => self.is_cloned(e),
            Ty::Result(a, b) => self.is_cloned(a) && self.is_cloned(b),
            Ty::Slice(_) | Ty::Writer => false,
            _ => true,
        }
    }

    fn is_copy(&self, t: &Ty) -> bool {
        match t {
            Ty::Struct(n) => self.structs.borrow().get(n).is_some_and(|s| s.0),
            Ty::Tuple(items) => items.iter().all(|t| self.is_copy(t)),
            Ty::Array(e, _) => self.is_copy(e),
            Ty::Result(ok, err) => self.is_copy(ok) && self.is_copy(err),
            Ty::Enum(name, args) => {
                let decl = &self.enums[name].0;
                if !self.has_data(name) || decl.copy.is_some() {
                    true
                } else if decl.generics.is_empty() {
                    false
                } else {
                    self.layout(t).1.iter().all(|v| v.fields.iter().all(|(_, t)| self.is_copy(t))) && !args.is_empty()
                }
            }
            _ => true,
        }
    }
    /// The Flint type written in the source, if the native compiler supports it.
    fn ty_of(&self, t: &TypeExpr) -> Option<Ty> {
        self.ty_in(t, &[])
    }

    /// A type written in the source, with the type parameters in `env` (of a generic enum).
    /// The associated type `name` of trait `tr` for a type (`type Output = Vec2;` of its impl).
    /// `want`: of the impl for these trait arguments (a type may have several
    /// impls of a generic trait).
    fn assoc_ty(&self, t: &Ty, tr: &str, name: &str, want: Option<&[Ty]>) -> Option<Ty> {
        let base = match t {
            Ty::Struct(n) => self.insts.borrow().get(n).map(|i| i.0.clone()).unwrap_or(n.clone()),
            Ty::Enum(n, _) => n.clone(),
            t => mangle(t),
        };
        let mut bases = vec![base];
        if let Ty::Slice(_) = t {
            bases.extend(self.slice_owners.iter().cloned());
        }
        if let Ty::Tuple(_) | Ty::Result(..) = t {
            bases = self.tuple_names(t);
        }
        let blanket = self.blanket_owners.get(tr).cloned();
        let all = bases.into_iter().chain(blanket).find_map(|b| self.impl_assoc.get(&(b, tr.to_string(), name.to_string())))?;
        for (ips, target, at, targs, wheres) in all {
            let mut ienv = Vec::new();
            unify(self, target, t, ips, &mut ienv);
            // (`T` of `impl<T> Mul<G<T>> for A` is found from the arguments wanted)
            for (a, w) in targs.iter().zip(want.unwrap_or_default()) {
                unify(self, a, w, ips, &mut ienv);
            }
            let ienv = self.add_assoc(wheres, ienv);
            if let Some(w) = want.filter(|_| all.len() > 1) {
                let have: Option<Vec<Ty>> = targs.iter().map(|a| self.ty_in(a, &ienv)).collect();
                if have.as_deref() != Some(w) {
                    continue;
                }
            }
            return self.ty_in(at, &ienv);
        }
        None
    }

    /// `T::Output` for these `where` clauses, added to the type parameters.
    fn add_assoc(&self, wheres: &[WhereClause], mut env: Vec<(String, Ty)>) -> Vec<(String, Ty)> {
        for w in wheres {
            let Some((_, t)) = env.iter().find(|(n, _)| *n == w.param.0).cloned() else { continue };
            let mut trs: Vec<String> = w.traits.iter().map(|t| t.0.clone()).collect();
            // `where T : Mul<f64>`: the trait's arguments, to pick the impl.
            let wants: Vec<Option<Vec<Ty>>> = w.trait_args.iter().map(|args| args.iter().map(|a| self.ty_in(&a.0, &env)).collect()).collect();
            let mut i = 0;
            while i < trs.len() {
                for s in self.trait_supers.get(&trs[i]).cloned().unwrap_or_default() {
                    if !trs.contains(&s) {
                        trs.push(s);
                    }
                }
                i += 1;
            }
            for tr in &trs {
                for a in self.trait_assoc.get(tr).cloned().unwrap_or_default() {
                    let name = format!("{}::{a}", w.param.0);
                    if env.iter().any(|(n, _)| *n == name) {
                        continue;
                    }
                    let want = w.traits.iter().position(|x| x.0 == *tr).and_then(|i| wants.get(i).cloned().flatten()).filter(|v| !v.is_empty());
                    if let Some(at) = self.assoc_ty(&t, tr, &a, want.as_deref()) {
                        env.push((name, at));
                    }
                }
            }
        }
        env
    }

    /// The tuple types of impls that `t` is a case of (`(A, u16)` for `(string, u16)`).
    fn tuple_names(&self, t: &Ty) -> Vec<String> {
        let fits = |params: &[String], te: &TypeExpr| {
            let mut env = Vec::new();
            unify(self, te, t, params, &mut env);
            self.ty_in(te, &env).as_ref() == Some(t)
        };
        self.tuple_owners.iter().filter(|(_, ps, te)| fits(ps, te)).map(|(o, ..)| o.clone()).collect()
    }

    fn ty_in(&self, t: &TypeExpr, env: &[(String, Ty)]) -> Option<Ty> {
        match t {
            TypeExpr::Named { name, legacy: None, .. } => {
                if let Some((_, t)) = env.iter().find(|(n, _)| n == name) {
                    return Some(t.clone());
                }
                if name == "Writer" {
                    return Some(Ty::Writer);
                }
                if let Some(target) = self.aliases.get(name) {
                    return self.ty_in(target, env);
                }
                if let Some(v) = parse_int_literal(name) {
                    return Some(Ty::Num(v as i128));
                }
                Ty::prim(name)
                    .or_else(|| self.has_struct(name).then(|| Ty::Struct(name.clone())))
                    .or_else(|| self.enums.get(name).filter(|e| e.0.generics.is_empty()).map(|_| Ty::Enum(name.clone(), Vec::new())))
            }
            TypeExpr::Generic { name, args, .. } => {
                let args: Vec<Ty> = args.iter().map(|a| self.ty_in(&a.0, env)).collect::<Option<_>>()?;
                if name == "Result" && args.len() == 2 {
                    return Some(Ty::Result(Box::new(args[0].clone()), Box::new(args[1].clone())));
                }
                if self.gstructs.contains_key(name) {
                    return self.instance(name, args);
                }
                let (decl, ..) = self.enums.get(name)?;
                (decl.generics.len() == args.len()).then(|| Ty::Enum(name.clone(), args))
            }
            TypeExpr::Tuple { elems, .. } => Some(Ty::Tuple(elems.iter().map(|e| self.ty_in(&e.0, env)).collect::<Option<_>>()?)),
            TypeExpr::Array { elem, len: Some(n), .. } => {
                let e = self.ty_in(&elem.0, env)?;
                let len = match env.iter().find(|(p, _)| *p == n.0) {
                    Some((_, Ty::Num(v))) => *v as u64,
                    _ => match parse_int_literal(&n.0) {
                        Some(v) => v as u64,
                        None => *self.consts.get(&n.0)? as u64,
                    },
                };
                Some(Ty::Array(Box::new(e), len))
            }
            TypeExpr::Array { elem, len: None, .. } => Some(Ty::Slice(Box::new(self.ty_in(&elem.0, env)?))),
            TypeExpr::Ptr { elem, .. } => Some(Ty::Ptr(Box::new(self.ty_in(&elem.0, env)?))),
            TypeExpr::Func { ret, params, c_abi } => {
                let r = self.ty_in(&ret.0, env)?;
                let how = self.ret_how(&r, mark_of(&ret.0));
                let ps = params.iter().map(|(m, t)| Some((*m, self.ty_in(&t.0, env)?))).collect::<Option<Vec<_>>>()?;
                Some(Ty::Func(ps, Box::new(r), how, *c_abi))
            }
            _ => None,
        }
    }
}

fn mark_of(t: &TypeExpr) -> Mode {
    match t {
        TypeExpr::Named { mark, .. } | TypeExpr::Tuple { mark, .. } | TypeExpr::Generic { mark, .. } | TypeExpr::Array { mark, .. } | TypeExpr::Ptr { mark, .. } => *mark,
        TypeExpr::Func { .. } | TypeExpr::Value { .. } => Mode::Read,
        TypeExpr::Lifetime { inner, .. } => mark_of(&inner.0),
    }
}

/// `"a\nb"` as an LLVM constant (`c"a\0Ab\00"`) and its length with the final 0.
fn llvm_string(text: &str) -> (String, usize) {
    (format!("{}\\00", llvm_bytes(text.as_bytes())), text.len() + 1)
}

/// Bytes as they are written inside `c"..."`.
fn llvm_bytes(bytes: &[u8]) -> String {
    let mut out = String::new();
    for &b in bytes {
        if (0x20..0x7f).contains(&b) && b != b'"' && b != b'\\' {
            out.push(b as char);
        } else {
            let _ = write!(out, "\\{b:02X}");
        }
    }
    out
}

/// What one module needs besides its functions.
#[derive(Default)]
struct ModState {
    strings: String,
    n_str: usize,
    decls: BTreeSet<String>,
    /// Instances of generic code used by this module: name → (generic code, type arguments).
    instances: BTreeMap<String, (String, Vec<(String, Ty)>)>,
    /// Functions made for types (`#drop.T`, `#copy.T`, `#write.T`): name → (kind, type).
    helpers: BTreeMap<String, (String, Ty)>,
    /// Lambdas of this module: name → (the function, type arguments of the code
    /// around, the struct type of a closure).
    lambdas: BTreeMap<String, (Func, Vec<(String, Ty)>, Option<String>)>,
    /// `#[trackCaller]` functions used as values: name → the function in between.
    values: BTreeMap<String, String>,
    /// Uses of constants whose value depends on a type (see `const_uses`).
    const_uses: BTreeSet<ConstUse>,
    /// The code made now gives a constant its value: what it uses is part of that value.
    in_const: bool,
}

impl ModState {
    fn string(&mut self, text: &str) -> String {
        let (lit, len) = llvm_string(text);
        self.data(&lit, len)
    }

    /// The bytes of a file stored in the program.
    fn bytes(&mut self, b: &[u8]) -> String {
        self.data(&llvm_bytes(b), b.len())
    }

    fn data(&mut self, lit: &str, len: usize) -> String {
        let name = format!("@.str.{}", self.n_str);
        self.n_str += 1;
        let _ = writeln!(self.strings, "{name} = private unnamed_addr constant [{len} x i8] c\"{lit}\"");
        name
    }
}

type R<T> = Result<T, ()>;

/// A Flint name as part of an LLVM local name.
fn ll_name(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect()
}

/// How a function gives back its result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ret {
    /// A number, `bool`, slice or nothing: as an LLVM value.
    Value,
    /// A new value kept in memory: the caller passes where to put it (`sret`).
    Sret,
    /// A borrow (of a parameter): its address.
    Borrow,
}

/// What a call needs to know about a function.
#[derive(Clone)]
struct Sig {
    ret: Ty,
    how: Ret,
    /// How every parameter takes its argument (a method's receiver is the first).
    params: Vec<(Mode, Ty)>,
    /// Called the C way (`extern "C" i32 fn f(...) { ... }` or a value of such a type):
    /// small integers and `bool` are widened as C does.
    c: bool,
    /// `#[trackCaller]`: the last argument is the place of the call (`file:line:col`),
    /// reported when the program stops inside. The span is the function's name.
    track: Option<Span>,
    /// The function has `req` to check and no `#[trackCaller]`: a call where `req` was
    /// proven gives `null` as the place of the call.
    req_only: bool,
}

/// How C passes a small integer or `bool` (LLVM attribute, with a leading space).
fn c_attr(t: &Ty) -> &'static str {
    match t {
        Ty::Bool | Ty::Int(8 | 16, Sg::U) => " zeroext",
        Ty::Int(8 | 16, Sg::I) => " signext",
        _ => "",
    }
}

impl Sig {
    fn param_ll(ctx: &Ctx, m: Mode, t: &Ty) -> String {
        // (a `void` value has nothing in it: `T x` with `T` = `void` is an address nobody reads)
        if t.is_mem() || *t == Ty::Void || (m == Mode::Mut && !matches!(t, Ty::Slice(_))) { "ptr".into() } else { ctx.ll(t) }
    }
    fn ret_ll(&self, ctx: &Ctx) -> String {
        match self.how {
            Ret::Value if self.c && !c_attr(&self.ret).is_empty() => format!("{} {}", c_attr(&self.ret).trim_start(), ctx.ll(&self.ret)),
            Ret::Value => ctx.ll(&self.ret),
            Ret::Sret => "void".into(),
            Ret::Borrow => "ptr".into(),
        }
    }
    fn decl(&self, ctx: &Ctx, name: &str) -> String {
        let mut ps: Vec<String> = Vec::new();
        if self.how == Ret::Sret {
            ps.push("ptr".into());
        }
        ps.extend(self.params.iter().map(|(m, t)| format!("{}{}", Self::param_ll(ctx, *m, t), if self.c { c_attr(t) } else { "" })));
        if self.track.is_some() {
            ps.push("ptr".into());
        }
        format!("{} {}({})", self.ret_ll(ctx), symbol(name), ps.join(", "))
    }
}

/// Every `linkonce_odr` function gets its own COMDAT group: on Windows (COFF)
/// the linker keeps one copy only of functions in such a group and reports
/// the others as duplicate symbols (ELF and Mach-O work either way).
fn with_comdats(ir: &str) -> String {
    let mut groups = String::new();
    let mut out = String::with_capacity(ir.len() + 256);
    for line in ir.split_inclusive('\n') {
        let sym = line.strip_prefix("define linkonce_odr ").and_then(|rest| {
            let at = rest.find("@\"")?;
            let end = rest[at + 2..].find('"')? + at + 3;
            Some(rest[at..end].to_string())
        });
        match (sym, line.trim_end().strip_suffix(" {")) {
            (Some(sym), Some(head)) => {
                let _ = writeln!(groups, "${} = comdat any", &sym[1..]);
                // (`comdat` goes before `personality`.)
                match head.split_once(" personality ptr ") {
                    Some((a, b)) => {
                        let _ = writeln!(out, "{a} comdat personality ptr {b} {{");
                    }
                    None => {
                        out.push_str(head);
                        out.push_str(" comdat {\n");
                    }
                }
            }
            _ => out.push_str(line),
        }
    }
    if groups.is_empty() {
        return out;
    }
    groups.push('\n');
    groups + &out
}

/// The signature of a function (with `receiver` for a method), or why it is not supported.
fn signature(ctx: &Ctx, f: &Func, receiver: Option<(Mode, Ty)>, env: &[(String, Ty)]) -> Result<Sig, Diag> {
    let ret = ctx.ty_in(&f.ret.0, env).ok_or_else(|| unsupported(f.ret.1.clone(), "this return type"))?;
    let mark = mark_of(&f.ret.0);
    // `Option<V> fn get(this, ...)` without `own`: a new `Option` that keeps the
    // address of a `V` (a copied `V` is kept as a copy unless it is `mut`).
    let ret = match ret {
        Ty::Enum(n, a) if n == "Option" && a.len() == 1 && mark != Mode::Own && !matches!(a[0], Ty::Slice(_)) && (mark == Mode::Mut || !ctx.is_copy(&a[0])) => Ty::Enum(n, vec![Ty::Ptr(Box::new(a[0].clone()))]),
        t => t,
    };
    let how = if matches!(&ret, Ty::Enum(n, a) if n == "Option" && matches!(a.first(), Some(Ty::Ptr(_) | Ty::Slice(_)))) && mark != Mode::Own { Ret::Sret } else { ctx.ret_how(&ret, mark) };
    let mut params: Vec<(Mode, Ty)> = receiver.into_iter().collect();
    for p in &f.params {
        if p.pack {
            // `Args... args`: one parameter for each type of the pack (`Args#0`, `Args#1`, ...).
            for t in pack_types(&p.ty.0, env) {
                params.push((p.mode, t));
            }
            continue;
        }
        match ctx.ty_in(&p.ty.0, env).filter(|t| *t != Ty::Void) {
            Some(t) => params.push((p.mode, t)),
            None => return Err(unsupported(p.ty.1.clone(), "a parameter of this type")),
        }
    }
    // (C does not say where it calls from: there `req` is always checked, see `emit_fn`.)
    let asks = !f.checks.is_empty() && !f.c_export;
    Ok(Sig { ret, how, params, c: f.c_export, track: (f.track_caller || asks).then(|| f.name.1.clone()), req_only: !f.track_caller && asks })
}

/// The name of a pack of types (`Args` of `Args... args`).
fn pack_name(t: &TypeExpr) -> &str {
    match t {
        TypeExpr::Named { name, .. } => name,
        _ => "",
    }
}

/// The types of the pack `Args` in an instance: `Args#0`, `Args#1`, ... of its type arguments.
fn pack_types(t: &TypeExpr, env: &[(String, Ty)]) -> Vec<Ty> {
    let name = pack_name(t);
    let mut out = Vec::new();
    while let Some((_, t)) = env.iter().find(|(n, _)| *n == format!("{name}#{}", out.len())) {
        out.push(t.clone());
    }
    out
}

/// A local variable.
#[derive(Clone)]
struct Var {
    /// The address of the value, or (with `by_ref`) of a pointer to it.
    slot: String,
    t: Ty,
    by_ref: bool,
    /// Memory for an owned value of a `by_ref` variable.
    backing: Option<String>,
    /// For values that need cleaning up: an `i1` that says whether the
    /// variable owns a value right now (it is cleared when the value is given away).
    flag: Option<String>,
}

/// A `match` with a value being compiled.
struct ArmValue {
    /// The type its place wants.
    hint: Option<Ty>,
    /// The arms lend something: the value is an address (`Info::lent_matches`).
    lent: bool,
    /// Where the arms put the value, once the first of them did.
    out: Option<(String, Ty)>,
}

/// Generates the body of one function.
struct Gen<'a> {
    /// The widened arguments of `...` for the C call being made.
    c_extra: Option<Vec<String>>,
    /// Inside the checks of `req`: a panic shows the place of the call.
    in_req: bool,
    project: &'a Project,
    info: &'a Info,
    ctx: &'a Ctx,
    module: usize,
    st: &'a mut ModState,
    externs: &'a mut BTreeMap<String, String>,
    errs: Vec<Diag>,
    allocas: String,
    body: String,
    n: usize,
    /// Label of the block being written.
    cur: String,
    terminated: bool,
    scopes: Vec<HashMap<String, Var>>,
    /// (break target, continue target, number of scopes, number of temporaries) of the loops around.
    loops: Vec<(String, String, usize, usize)>,
    /// The `match` expressions around the arm being compiled.
    arm_values: Vec<ArmValue>,
    /// The `match` compiled last gives no value: all its arms leave.
    no_value: bool,
    /// Per scope: the variables that may own a value to clean up, in the order they were made.
    owned: Vec<Vec<Var>>,
    /// Fields given away out of a variable (`own p.name`), by the variable's
    /// slot: the path of fields and an `i1` that is set while the field is gone.
    parts: HashMap<String, Vec<(Vec<String>, String)>>,
    /// New values of the statement being compiled that nobody took yet:
    /// address, type and the `i1` that says whether it still must be cleaned up.
    temps: Vec<(String, Ty, String)>,
    /// The index of the last element (`$`) of the arrays being indexed, as i64.
    /// Addresses (LLVM names) that lie in a packed struct.
    unaligned: HashSet<String>,
    dollars: Vec<String>,
    sig: Sig,
    /// The type the next expression must have, when the place it goes to
    /// knows it (`Option<i32> x = None;`, `return Ok(1);`).
    hint: Option<Ty>,
    /// The next call of a `mut i32 fn` gives the address of the number, not its value.
    want_addr: bool,
    /// The type arguments of the generic code being compiled (`T` = `i32`, `N` = 4).
    env: Vec<(String, Ty)>,
    /// The pack parameter of a variadic function: its name, the name of its
    /// pack of types and how many values it has in this instance (`args#0`, ...).
    pack: Option<(String, String, usize)>,
    /// Everything this function may have to clean up when a panic leaves it.
    cleanups: Vec<Cleanup>,
    /// Inside the code that cleans up after a panic (see `unwind_native`).
    in_pad: bool,
}

impl<'a> Gen<'a> {
    fn fail<T>(&mut self, span: &Span, what: &str) -> R<T> {
        self.errs.push(unsupported(span.clone(), what));
        Err(())
    }

    fn tmp(&mut self) -> String {
        self.n += 1;
        format!("%t{}", self.n)
    }

    fn new_label(&mut self, base: &str) -> String {
        self.n += 1;
        format!("{base}{}", self.n)
    }

    fn ll(&self, t: &Ty) -> String {
        self.ctx.ll(t)
    }

    fn ty_of(&self, t: &TypeExpr) -> Option<Ty> {
        self.ctx.ty_in(t, &self.env)
    }

    /// The value of a number parameter (`N`) of the generic code being compiled.
    fn num_param(&self, name: &str) -> Option<i128> {
        match self.env.iter().find(|(n, _)| n == name) {
            Some((_, Ty::Num(v))) => Some(*v),
            _ => None,
        }
    }

    /// What `recv.method(...)` / `Type::method(...)` calls for a value of type `t`:
    /// a plain function, or generic code with its type arguments.
    fn method_target(&self, t: &Ty, method: &str) -> Option<(String, Vec<(String, Ty)>)> {
        self.own_method_target(t, method).or_else(|| {
            // A method of a blanket impl (`impl<T> Borrow<T> for T`), with `T` = this type.
            let owner = self.info.blanket_methods.get(method)?;
            let key = format!("{owner}::{method}");
            let Some(g) = self.ctx.gfns.get(&key) else {
                // (the default body of the trait)
                return self.named_method_target(t, method, owner.clone(), Some(owner.clone()));
            };
            let mut env = Vec::new();
            if let Some(o) = &g.owner {
                unify(self.ctx, o, t, &g.params, &mut env);
            }
            Some((key, env))
        })
    }

    /// The function `T::name()` means for the type `t`: also the one of a generic trait
    /// with the arguments the checker knew (`code[f64]`).
    fn static_target(&self, t: &Ty, name: &str, span: &Span) -> Option<(String, Vec<(String, Ty)>)> {
        let plain = self.plain_method(name, span);
        self.method_target(t, name).filter(|_| plain != Some(false)).or_else(|| {
            let v = self.method_variant(t, name, span)?;
            self.method_target(t, &v)
        })
    }

    fn own_method_target(&self, t: &Ty, method: &str) -> Option<(String, Vec<(String, Ty)>)> {
        if let Ty::Array(..) = t {
            // `impl<T, usize N> ... for T[N]`: one generic impl for every array.
            let key = self.ctx.gfns.keys().find(|k| {
                k.rsplit_once("]::").is_some_and(|(o, m)| {
                    o.contains('[') && !o.ends_with('[') && (m == method || m.strip_prefix(method).is_some_and(|r| r.starts_with('[')))
                })
            });
            let Some(key) = key else {
                // The default body of a trait method.
                let owner = self.ctx.defaults.keys().find_map(|k| k.strip_suffix(method)?.strip_suffix("::").filter(|o| o.ends_with(']') && !o.ends_with("[]")))?;
                return self.named_method_target(t, method, owner.to_string(), Some(owner.to_string()));
            };
            let g = &self.ctx.gfns[key];
            let mut env = Vec::new();
            if let Some(o) = &g.owner {
                unify(self.ctx, o, t, &g.params, &mut env);
            }
            return Some((key.clone(), env));
        }
        let (name, template) = match t {
            Ty::Struct(n) => (n.clone(), self.ctx.insts.borrow().get(n).map(|i| i.0.clone())),
            Ty::Enum(n, a) => (n.clone(), (!a.is_empty()).then(|| n.clone())),
            // `impl Twice for i32`, `impl Index<Range> for string`.
            Ty::Int(..) | Ty::F32 | Ty::F64 | Ty::Bool | Ty::Char | Ty::Str | Ty::Writer | Ty::Void => (mangle(t), None),
            Ty::Slice(_) => {
                // `impl X for u8[]`, else `impl<T> X for T[]`.
                return std::iter::once(mangle(t)).chain(self.ctx.slice_owners.iter().cloned()).find_map(|n| self.named_method_target(t, method, n, None));
            }
            // `impl MyTrait for (string, u16)`, `impl<A, B> MyTrait for (A, B)`.
            Ty::Tuple(_) | Ty::Result(..) => return self.ctx.tuple_names(t).into_iter().find_map(|n| self.named_method_target(t, method, n, None)),
            _ => return None,
        };
        self.named_method_target(t, method, name, template)
    }

    /// The method of `t` whose `impl` names the type `name` (or the generic `template`).
    fn named_method_target(&self, t: &Ty, method: &str, name: String, template: Option<String>) -> Option<(String, Vec<(String, Ty)>)> {
        let plain = format!("{name}::{method}");
        if template.is_none() && self.ctx.fns.contains_key(&plain) {
            return Some((plain, Vec::new()));
        }
        let base = template.clone().unwrap_or(name.clone());
        let key = format!("{base}::{method}");
        if let Some(g) = self.ctx.gfns.get(&key) {
            let mut env = Vec::new();
            if let Some(o) = &g.owner {
                unify(self.ctx, o, t, &g.params, &mut env);
            }
            env.push(("Self".to_string(), t.clone()));
            return Some((key, env));
        }
        // The default body of a trait method, with `Self` = this type.
        let at = if self.ctx.defaults.contains_key(&plain) { plain } else { key };
        let d = self.ctx.defaults.get(&at)?.clone();
        if !self.ctx.gfns.contains_key(&d) {
            return None;
        }
        let mut env = vec![("Self".to_string(), t.clone())];
        // A generic trait: its parameters are the arguments of this type's impl.
        let tr = d.rsplit_once("::").unwrap_or_default().0.to_string();
        let mut targs = Vec::new();
        let mut known = true;
        if let Some((ips, target, args)) = self.ctx.trait_args.get(&at) {
            let mut ienv = Vec::new();
            unify(self.ctx, target, t, ips, &mut ienv);
            ienv.push(("Self".to_string(), t.clone()));
            for (n, a) in args {
                // (`G<U>` of `impl<U> Mix<G<U>> for A`: found from the arguments of the call)
                let Some(a) = self.ctx.ty_in(a, &ienv) else {
                    known = false;
                    continue;
                };
                targs.push(a.clone());
                env.push((n.clone(), a));
            }
        }
        let mut all = vec![tr.clone()];
        let mut i = 0;
        while i < all.len() {
            for s in self.ctx.trait_supers.get(&all[i]).cloned().unwrap_or_default() {
                if !all.contains(&s) {
                    all.push(s);
                }
            }
            i += 1;
        }
        if !known && self.ctx.trait_assoc.get(&tr).is_some_and(|a| !a.is_empty()) {
            return None;
        }
        for tr in all.clone() {
            for a in self.ctx.trait_assoc.get(&tr).cloned().unwrap_or_default() {
                let of = (tr == all[0]).then_some(&targs[..]).filter(|a| !a.is_empty());
                if let Some(at) = self.ctx.assoc_ty(t, &tr, &a, of) {
                    env.push((format!("Self::{a}"), at.clone()));
                    env.push((a, at));
                }
            }
        }
        Some((d, env))
    }

    /// `T::Output` for the `where` clauses of generic code: added to its parameters.
    fn with_assoc(&self, key: &str, env: Vec<(String, Ty)>) -> Vec<(String, Ty)> {
        let Some(g) = self.ctx.gfns.get(key) else { return env };
        self.ctx.add_assoc(&g.func.wheres, env)
    }

    /// The signature of a function to call, without making an instance yet.
    fn peek_sig(&self, key: &str, env: &[(String, Ty)]) -> Option<Sig> {
        if let Some(s) = self.ctx.fns.get(key) {
            return Some(s.clone());
        }
        let env = &self.with_assoc(key, env.to_vec())[..];
        let g = self.ctx.gfns.get(key)?;
        let receiver = match (&g.receiver, &g.owner) {
            (Some(m), Some(o)) => Some((*m, self.ctx.ty_in(o, env)?)),
            _ => None,
        };
        signature(self.ctx, &g.func, receiver, env).ok()
    }

    /// The name and signature of the function to call; generic code gets an
    /// instance in this module.
    /// Notes a call of the function of a constant (`T::SIDES`).
    fn note_const(&mut self, key: &str, env: &[(String, Ty)], span: &Span) {
        if !self.st.in_const && crate::assoc_consts::is_const_name(key) {
            let env = self.with_assoc(key, env.to_vec()).iter().map(|(n, t)| (n.clone(), type_text(t))).collect();
            self.st.const_uses.insert(ConstUse { func: key.to_string(), env, at: (span.start, span.end) });
        }
    }

    fn resolve(&mut self, key: &str, env: Vec<(String, Ty)>) -> Option<(String, Sig)> {
        let env = self.with_assoc(key, env);
        let sig = self.peek_sig(key, &env)?;
        if self.ctx.fns.contains_key(key) {
            return Some((key.to_string(), sig));
        }
        let inst = format!("{key}<{}>", env.iter().map(|(_, t)| mangle(t)).collect::<Vec<_>>().join(","));
        self.st.instances.entry(inst.clone()).or_insert((key.to_string(), env));
        Some((inst, sig))
    }

    /// Follows addresses inside packed structs (`unaligned`): an address
    /// computed from one is one too. Returns `true` for a `load` or `store` at
    /// such an address; it must not count on the alignment of its type.
    fn unaligned_line(&mut self, line: &str) -> bool {
        if let Some((r, rest)) = line.split_once(" = getelementptr ") {
            let base = rest.split(", ptr ").nth(1).and_then(|b| b.split(',').next()).unwrap_or("");
            if rest.starts_with("<{") || self.unaligned.contains(base) {
                self.unaligned.insert(r.to_string());
            }
            return false;
        }
        !self.unaligned.is_empty()
            && (line.starts_with("store ") || line.contains(" = load "))
            && line.rsplit_once(", ptr ").is_some_and(|(_, a)| self.unaligned.contains(a))
    }

    /// The value at `addr`, copied to an aligned address when it lies in a packed struct.
    fn aligned(&mut self, addr: &str, t: &Ty) -> String {
        if !self.unaligned.contains(addr) {
            return addr.to_string();
        }
        let a = self.alloca(t, "aligned");
        self.copy_mem(&a, addr, t);
        a
    }

    fn emit(&mut self, line: &str) {
        if self.terminated {
            // Code after `return`/`break`: a block nothing jumps to.
            let l = self.new_label("dead");
            self.start(&l);
        }
        self.body.push_str("  ");
        self.body.push_str(line);
        if self.unaligned_line(line) {
            self.body.push_str(", align 1");
        }
        self.body.push('\n');
    }

    /// Ends the block with a jump / `ret` / `unreachable`.
    fn term(&mut self, line: &str) {
        if !self.terminated {
            self.emit(line);
            self.terminated = true;
        }
    }

    fn br(&mut self, label: &str) {
        self.term(&format!("br label %{label}"));
    }

    fn start(&mut self, label: &str) {
        if !self.terminated {
            self.body.push_str(&format!("  br label %{label}\n"));
        }
        self.body.push_str(&format!("{label}:\n"));
        self.cur = label.to_string();
        self.terminated = false;
    }

    /// Memory in the function's frame for a value of type `t`.
    fn alloca(&mut self, t: &Ty, name: &str) -> String {
        self.n += 1;
        let slot = format!("%{name}.{}", self.n);
        // `void` (e.g. the value in `Ok(v)` of `Result<void, E>`) takes no memory
        let ll = if *t == Ty::Void { "{}".to_string() } else { self.ll(t) };
        let _ = writeln!(self.allocas, "  {slot} = alloca {ll}");
        slot
    }

    fn alloca_ptr(&mut self, name: &str) -> String {
        self.n += 1;
        let slot = format!("%{name}.{}", self.n);
        let _ = writeln!(self.allocas, "  {slot} = alloca ptr");
        slot
    }

    /// Copies a value kept in memory.
    fn copy_mem(&mut self, dst: &str, src: &str, t: &Ty) {
        self.st.decls.insert("declare void @llvm.memmove.p0.p0.i64(ptr, ptr, i64, i1)".into());
        let size = format!("ptrtoint (ptr getelementptr ({}, ptr null, i32 1) to i64)", self.ll(t));
        self.emit(&format!("call void @llvm.memmove.p0.p0.i64(ptr {dst}, ptr {src}, i64 {size}, i1 false)"));
    }

    /// Writes a value (an LLVM value, or the address of a memory value) to `addr`.
    fn store(&mut self, addr: &str, v: &str, t: &Ty) {
        if *t == Ty::Void {
            return;
        }
        if t.is_mem() {
            self.claim(v, t);
            self.copy_mem(addr, v, t);
        } else {
            let ll = self.ll(t);
            self.emit(&format!("store {ll} {v}, ptr {addr}"));
        }
    }

    /// Reads the value at `addr` (memory values stay where they are).
    fn load(&mut self, addr: &str, t: &Ty) -> String {
        if *t == Ty::Void {
            return "0".into();
        }
        if t.is_mem() {
            return self.aligned(addr, t);
        }
        let r = self.tmp();
        let ll = self.ll(t);
        self.emit(&format!("{r} = load {ll}, ptr {addr}"));
        r
    }

    /// `file:line:col` of a span.
    fn loc(&self, span: &Span) -> String {
        self.project.place(span.start)
    }

    /// Whether a panic here shows the place of the call: in a `#[trackCaller]`
    /// function, and in the checks of `req`.
    fn reports_caller(&self) -> bool {
        self.sig.track.is_some() && (!self.sig.req_only || self.in_req)
    }

    /// The address of the text `file:line:col` for an error at `span`: inside a
    /// `#[trackCaller]` function it is the place of the call.
    fn at(&mut self, span: &Span) -> String {
        if self.reports_caller() {
            return "%caller".to_string();
        }
        let loc = self.loc(span);
        self.st.string(&loc)
    }

    /// Stops the program with `msg` when `cond` (an `i1`) is true.
    fn panic_if(&mut self, cond: &str, msg: &str, span: &Span) {
        if self.reports_caller() {
            let s = self.st.string(msg);
            self.rt("declare void @flint_runtime_error(ptr, i64, ptr)");
            return self.panic_call_if(cond, &format!("call void @flint_runtime_error(ptr {s}, i64 {}, ptr %caller)", msg.len()));
        }
        let text = format!("runtime error: {msg} (at {})", self.loc(span));
        let s = self.st.string(&text);
        self.st.decls.insert("declare void @flint_panic(ptr)".into());
        let bad = self.new_label("panic");
        let ok = self.new_label("ok");
        self.term(&format!("br i1 {cond}, label %{bad}, label %{ok}"));
        self.start(&bad);
        self.emit_unwinding(&format!("call void @flint_panic(ptr {s})"));
        self.term("unreachable");
        self.start(&ok);
    }

    /// Calls a runtime function that reports a bad index or slice and stops.
    fn panic_call_if(&mut self, cond: &str, call: &str) {
        let bad = self.new_label("panic");
        let ok = self.new_label("ok");
        self.term(&format!("br i1 {cond}, label %{bad}, label %{ok}"));
        self.start(&bad);
        self.emit_unwinding(call);
        self.term("unreachable");
        self.start(&ok);
    }

    fn var(&self, name: &str) -> Option<Var> {
        self.scopes.iter().rev().find_map(|s| s.get(name).cloned()).or_else(|| {
            // A `const`/`static`: its memory is a global of the program.
            let (t, _) = self.ctx.globals.get(name)?;
            Some(Var { slot: symbol(name), t: t.clone(), by_ref: false, backing: None, flag: None })
        })
    }

    /// A new variable holding a number, `bool` or slice.
    fn declare(&mut self, name: &str, ty: &Ty) -> String {
        let slot = self.alloca(ty, &format!("v.{}", ll_name(name)));
        self.scopes.last_mut().unwrap().insert(name.to_string(), Var { slot: slot.clone(), t: ty.clone(), by_ref: false, backing: None, flag: None });
        slot
    }

    /// A new variable holding a memory value: a pointer to it, and memory for
    /// a value it owns.
    fn declare_mem(&mut self, name: &str, ty: &Ty) -> Var {
        let slot = self.alloca_ptr(&format!("v.{}", ll_name(name)));
        let backing = self.alloca(ty, &format!("own.{}", ll_name(name)));
        let flag = self.ctx.needs_drop(ty).then(|| self.flag_alloca());
        let v = Var { slot, t: ty.clone(), by_ref: true, backing: Some(backing), flag };
        self.scopes.last_mut().unwrap().insert(name.to_string(), v.clone());
        if v.flag.is_some() {
            self.owned.last_mut().unwrap().push(v.clone());
            self.cleanups.push(Cleanup::Var(v.clone()));
        }
        v
    }

    /// The variables a closure uses, in the scope of its body: `%closure` is its address.
    fn enter_closure(&mut self, name: &str) {
        let def = self.ctx.closures.borrow()[name].clone();
        let tl = self.ll(&Ty::Struct(name.to_string()));
        for (i, (n, t, kept)) in def.captures.iter().enumerate() {
            let mut at = format!("%c.{i}");
            let _ = writeln!(self.allocas, "  {at} = getelementptr {tl}, ptr %closure, i32 0, i32 {i}");
            if kept_by_address(t, *kept) {
                let _ = writeln!(self.allocas, "  %k.{i} = load ptr, ptr {at}");
                at = format!("%k.{i}");
            }
            let var = if t.is_mem() {
                let slot = self.alloca_ptr(&format!("v.{}", ll_name(n)));
                let _ = writeln!(self.allocas, "  store ptr {at}, ptr {slot}");
                // Called only once: the body cleans up what the closure took.
                let flag = (def.once && *kept == Kept::Moved && self.ctx.needs_drop(t)).then(|| self.flag_alloca());
                if let Some(f) = &flag {
                    let _ = writeln!(self.allocas, "  store i1 true, ptr {f}");
                }
                Var { slot, t: t.clone(), by_ref: true, backing: None, flag }
            } else {
                Var { slot: at, t: t.clone(), by_ref: false, backing: None, flag: None }
            };
            if var.flag.is_some() {
                self.owned[0].push(var.clone());
                self.cleanups.push(Cleanup::Var(var.clone()));
            }
            self.scopes[0].insert(n.clone(), var);
        }
    }

    /// The address of a variable's value.
    fn var_addr(&mut self, v: &Var) -> String {
        if v.by_ref {
            let r = self.tmp();
            self.emit(&format!("{r} = load ptr, ptr {}", v.slot));
            r
        } else {
            v.slot.clone()
        }
    }

    fn lit_ty(&self, span: &Span) -> Option<Ty> {
        self.info.lits.get(&(span.start, span.end)).copied().and_then(Ty::from_type)
    }

    /// The LLVM constant for the value of a `const`/`static` (`decls`: all globals by
    /// name), if it can be data in the program image, with its LLVM type before it. The
    /// type is that of `t`, except that a union shows the field that is set.
    fn const_value(&mut self, e: &Spanned<Expr>, t: &Ty, decls: &HashMap<&str, &GlobalDecl>, depth: u32) -> Option<(String, String)> {
        if depth > 64 {
            return None;
        }
        if let (Ty::Array(..), Expr::Bytes(b)) = (t, &e.0) {
            return Some((self.ll(t), format!("c\"{}\"", llvm_bytes(b))));
        }
        if let Expr::Deref(p) = &e.0 {
            // The value behind a borrow that is a global: `*LOGO`.
            let Expr::Var(n) = &p.0 else { return None };
            let Expr::AddrOf { inner, .. } = &const_field(decls.get(n.as_str())?.value.as_ref()?, decls, 0)?.0 else { return None };
            return self.const_value(inner, t, decls, depth + 1);
        }
        if let (Ty::Ptr(to), Expr::AddrOf { inner, .. }) = (t, &e.0) {
            // `&x`: the address of another global.
            let Expr::Var(n) = &inner.0 else { return None };
            return match (&**to, self.ctx.globals.get(n)) {
                (Ty::Slice(_), _) => self.const_value(inner, to, decls, depth + 1),
                (_, Some((g, _))) if *g == **to => Some((self.ll(t), symbol(n))),
                _ => None,
            };
        }
        if let Expr::Var(n) = &e.0 {
            let d = *decls.get(n.as_str())?;
            if let (Ty::Slice(_), Some((Ty::Array(_, len), _))) = (t, self.ctx.globals.get(n)) {
                // A slice of an array that is a global: its address and length.
                return Some((self.ll(t), format!("{{ ptr {}, i64 {len} }}", symbol(n))));
            }
            return self.const_value(d.value.as_ref()?, t, decls, depth + 1);
        }
        if let Expr::Field { .. } = &e.0 {
            // `ORIGIN.x`: the value written for the field.
            let v = const_field(e, decls, 0)?;
            return self.const_value(v, t, decls, depth + 1);
        }
        if let (Ty::Str, Expr::Str(text)) = (t, &e.0) {
            return Some((self.ll(t), self.str_const(text)));
        }
        let float = |e: &Expr| -> Option<f64> {
            match e {
                Expr::Float(x) => Some(parse_float_literal(x)),
                Expr::Int(x) => parse_int_literal(x).map(|v| v as f64),
                _ => None,
            }
        };
        let is_zero = |v: &str| matches!(v, "0" | "false" | "null" | "zeroinitializer" | "0x0000000000000000");
        let v = match (t, &e.0) {
            (Ty::Bool, Expr::Bool(b)) => Some(b.to_string()),
            (Ty::Char, Expr::Char(c)) => Some((*c as u32).to_string()),
            (Ty::F32 | Ty::F64, Expr::Unary(UnOp::Neg, x)) => Some(Self::float_const(-float(&x.0)?, t)),
            (Ty::F32 | Ty::F64, x) => Some(Self::float_const(float(x)?, t)),
            (Ty::Int(bits, _), x) => const_int(x, &self.ctx.consts).map(|v| Self::int_const(v as u128, *bits)),
            (Ty::Ptr(_), Expr::PtrCast { inner, .. }) => {
                let v = const_int(&inner.0, &self.ctx.consts)?;
                Some(if v == 0 { "null".into() } else { format!("inttoptr (i64 {} to ptr)", Self::int_const(v as u128, 64)) })
            }
            (Ty::Struct(n), Expr::StructLit { targs, fields, .. }) if targs.is_empty() && self.ctx.is_union(n) => {
                let [(fname, fe)] = &fields[..] else { return None };
                let (_, ft) = self.ctx.sfields(n).into_iter().find(|(f, _)| *f == fname.0)?;
                let (vt, v) = self.const_value(fe, &ft, decls, depth + 1)?;
                let whole = self.ll(t);
                if v == "zeroinitializer" {
                    return Some((whole, v));
                }
                // The value instead of the bytes, and unused bytes up to the size of the union.
                let (size, used) = (ll_layout(&whole, &self.ctx.target).0, ll_layout(&vt, &self.ctx.target).0);
                let packed = whole.starts_with('<');
                let empty = if packed { Vec::new() } else { self.ctx.sfields(n).iter().map(|(_, f)| format!("[0 x {}]", self.ll(f))).collect::<Vec<_>>() };
                let mut parts: Vec<(String, String)> = empty.into_iter().map(|t| (t, "zeroinitializer".to_string())).collect();
                parts.push((vt, v));
                parts.push((format!("[{} x i8]", size - used), "zeroinitializer".to_string()));
                parts.extend(self.ctx.align_mark(&self.ctx.template(n)).map(|m| (m, "zeroinitializer".to_string())));
                return Some(const_struct(&parts, packed));
            }
            (Ty::Struct(n), Expr::StructLit { targs, fields, .. }) if targs.is_empty() => {
                let mut parts = Vec::new();
                for (fname, ft) in self.ctx.sfields(n) {
                    let (_, fe) = fields.iter().find(|(f, _)| f.0 == fname)?;
                    parts.push(self.const_value(fe, &ft, decls, depth + 1)?);
                }
                let packed = self.ctx.packed.contains(&self.ctx.template(n));
                if !packed {
                    parts.extend(self.ctx.align_mark(&self.ctx.template(n)).map(|m| (m, "zeroinitializer".to_string())));
                }
                return Some(const_struct(&parts, packed));
            }
            (Ty::Tuple(ts), Expr::Tuple(items)) if ts.len() == items.len() => {
                let parts: Option<Vec<_>> = ts.iter().zip(items).map(|(t, i)| self.const_value(i, t, decls, depth + 1)).collect();
                return Some(const_struct(&parts?, false));
            }
            (Ty::Array(et, n), Expr::Array(items)) if *n as usize == items.len() => {
                let parts: Option<Vec<_>> = items.iter().map(|i| self.const_value(i, et, decls, depth + 1)).collect();
                return Some(const_array(&parts?, &self.ll(et)));
            }
            (Ty::Array(et, n), Expr::ArrayRepeat { value, counts }) if counts.len() == 1 => {
                let v = self.const_value(value, et, decls, depth + 1)?;
                if is_zero(&v.1) {
                    Some("zeroinitializer".into())
                } else if *n <= 65536 {
                    return Some(const_array(&vec![v; *n as usize], &self.ll(et)));
                } else {
                    None
                }
            }
            _ => None,
        };
        v.map(|v| (self.ll(t), v))
    }

    /// The value of a global that calls a function (`const usize N = mem::sizeOf<Head>();`)
    /// as data: computed when compiling.
    fn computed(&self, name: &str, t: &Ty) -> Option<(String, String)> {
        use crate::interp::Scalar;
        let v = match (t, self.info.values.get(name)?) {
            (Ty::Int(bits, _), Scalar::Bits(v)) => Self::int_const(*v, *bits),
            (Ty::Bool, Scalar::Bits(v)) => (*v != 0).to_string(),
            (Ty::Char, Scalar::Bits(v)) => v.to_string(),
            (Ty::F32 | Ty::F64, Scalar::Float(v)) => Self::float_const(*v, t),
            _ => return None,
        };
        Some((self.ll(t), v))
    }

    fn int_const(v: u128, bits: u32) -> String {
        let shift = 128 - bits;
        (((v << shift) as i128) >> shift).to_string()
    }

    fn float_const(v: f64, ty: &Ty) -> String {
        let v = if *ty == Ty::F32 { v as f32 as f64 } else { v };
        format!("0x{:016X}", v.to_bits())
    }

    /// Whether the value of `e` is a borrow (kept by address) and not a new or copied value.
    fn is_borrow(&self, e: &Spanned<Expr>) -> bool {
        match &e.0 {
            Expr::MutRef(_) | Expr::MutOf(_) => true,
            Expr::Var(_) | Expr::Field { .. } | Expr::Index { .. } | Expr::Deref(_) => self.info.borrows.contains(&(e.1.start, e.1.end)),
            Expr::Match { .. } => self.info.lent_matches.contains(&(e.1.start, e.1.end)),
            // `m.get(k).unwrap()` of an `Option` that keeps a borrow.
            Expr::MethodCall { .. } | Expr::Try(_) if self.info.kept_borrows.contains(&(e.1.start, e.1.end)) => true,
            Expr::Call(..) | Expr::MethodCall { .. } => self.call_sig(e).is_some_and(|s| s.how == Ret::Borrow),
            _ => false,
        }
    }

    /// Gives a memory variable a value: a borrow keeps the address, a new value is copied into its own memory.
    fn bind_mem(&mut self, var: &Var, v: &str, borrow: bool) {
        if borrow {
            self.emit(&format!("store ptr {v}, ptr {}", var.slot));
        } else {
            let backing = var.backing.clone().expect("memory variable");
            self.claim(v, &var.t);
            self.copy_mem(&backing, v, &var.t);
            self.emit(&format!("store ptr {backing}, ptr {}", var.slot));
        }
        if let Some(f) = &var.flag {
            self.emit(&format!("store i1 {}, ptr {f}", !borrow));
        }
    }

    // ----- cleaning up --------------------------------------------------

    /// A new `i1` (false at the start of the function).
    fn flag_alloca(&mut self) -> String {
        self.n += 1;
        let f = format!("%flag.{}", self.n);
        let _ = writeln!(self.allocas, "  {f} = alloca i1\n  store i1 false, ptr {f}");
        f
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::default());
        self.owned.push(Vec::new());
    }

    /// Leaves a scope: its variables' values are cleaned up (newest first).
    fn pop_scope(&mut self) {
        let vars = self.owned.pop().unwrap_or_default();
        self.scopes.pop();
        if !self.terminated {
            for v in vars.iter().rev() {
                self.drop_var(v);
            }
        }
    }

    /// Cleans up what the variables of the scopes from `depth` on own (before `return`/`break`).
    fn drop_scopes_from(&mut self, depth: usize) {
        if self.terminated {
            return;
        }
        for i in (depth..self.owned.len()).rev() {
            for v in self.owned[i].clone().iter().rev() {
                self.drop_var(v);
            }
        }
    }

    /// Runs `body` only when the flag is set, then clears the flag.
    fn if_flag(&mut self, flag: &str, body: impl FnOnce(&mut Self)) {
        let c = self.tmp();
        self.emit(&format!("{c} = load i1, ptr {flag}"));
        let (yes, no) = (self.new_label("drop"), self.new_label("dropped"));
        self.term(&format!("br i1 {c}, label %{yes}, label %{no}"));
        self.start(&yes);
        // First: when cleaning up panics, the value is not cleaned up again.
        self.emit(&format!("store i1 false, ptr {flag}"));
        body(self);
        self.br(&no);
        self.start(&no);
    }

    fn drop_var(&mut self, v: &Var) {
        let Some(flag) = v.flag.clone() else { return };
        let parts = self.parts.get(&v.slot).cloned().unwrap_or_default();
        self.if_flag(&flag, |g| {
            let a = g.var_addr(v);
            g.drop_except(&a, &v.t, &parts);
        });
        // The variable may get a new value (in a loop): all its fields are back.
        for (_, f) in &parts {
            self.emit(&format!("store i1 false, ptr {f}"));
        }
    }

    /// Cleans up the value at `addr` except the fields given away (`parts`:
    /// paths below this value, with their flags).
    fn drop_except(&mut self, addr: &str, t: &Ty, parts: &[(Vec<String>, String)]) {
        if parts.is_empty() {
            self.drop_at(addr, t);
            return;
        }
        if let Some((_, f)) = parts.iter().find(|(p, _)| p.is_empty()) {
            // The whole value may be gone.
            let f = f.clone();
            let rest: Vec<_> = parts.iter().filter(|(p, _)| !p.is_empty()).cloned().collect();
            let c = self.tmp();
            self.emit(&format!("{c} = load i1, ptr {f}"));
            let (yes, no) = (self.new_label("keep"), self.new_label("kept"));
            self.term(&format!("br i1 {c}, label %{no}, label %{yes}"));
            self.start(&yes);
            self.drop_except(addr, t, &rest);
            self.br(&no);
            self.start(&no);
            return;
        }
        let fields: Vec<String> = match t {
            Ty::Struct(n) if self.ctx.keeps_fields(n) => return,
            Ty::Struct(n) => self.ctx.sfields(n).into_iter().map(|(f, _)| f).collect(),
            Ty::Tuple(items) => (0..items.len()).map(|i| i.to_string()).collect(),
            _ => {
                self.drop_at(addr, t);
                return;
            }
        };
        for fname in fields {
            let sub: Vec<(Vec<String>, String)> = parts
                .iter()
                .filter(|(p, _)| p[0] == fname)
                .map(|(p, f)| (p[1..].to_vec(), f.clone()))
                .collect();
            let Ok((fa, ft)) = self.field_slot(addr, t, &(fname.clone(), 0..0)) else { continue };
            self.drop_except(&fa, &ft, &sub);
        }
    }

    /// `own p.name` (or `p.name.intoBytes()` with `own this`): the field is gone,
    /// so `p` no longer cleans it up.
    fn part_moved(&mut self, e: &Spanned<Expr>) {
        if self.info.moves.contains(&(e.1.start, e.1.end)) && !matches!(e.0, Expr::Var(_)) {
            self.part_gone(e);
        }
    }

    /// The value of a variable or of a field of it was taken.
    fn part_gone(&mut self, e: &Spanned<Expr>) {
        let mut path = Vec::new();
        let mut cur = e;
        while let Expr::Field { base, field } = &cur.0 {
            path.push(field.0.clone());
            cur = base;
        }
        let Expr::Var(name) = &cur.0 else { return };
        let Some(var) = self.var(name) else { return };
        let Some(whole) = &var.flag else { return };
        if path.is_empty() {
            self.emit(&format!("store i1 false, ptr {whole}"));
            return;
        }
        path.reverse();
        let list = self.parts.get(&var.slot).cloned().unwrap_or_default();
        let flag = match list.iter().find(|(p, _)| *p == path) {
            Some((_, f)) => f.clone(),
            None => {
                let f = self.flag_alloca();
                self.parts.entry(var.slot.clone()).or_default().push((path, f.clone()));
                f
            }
        };
        self.emit(&format!("store i1 true, ptr {flag}"));
    }

    /// `p.name = ...`: the old value of the place is cleaned up, unless it was
    /// given away; a field given away is back.
    fn replace_place(&mut self, target: &Place, addr: &str, v: &str, t: &Ty) {
        let mut path = Vec::new();
        for seg in &target.path {
            match seg {
                Seg::Field(f) => path.push(f.0.clone()),
                _ => {
                    self.replace_at(addr, v, t);
                    return;
                }
            }
        }
        let slot = self.var(&target.root.0).map(|v| v.slot);
        let parts: Vec<(Vec<String>, String)> = slot
            .and_then(|s| self.parts.get(&s).cloned())
            .unwrap_or_default()
            .into_iter()
            .filter(|(p, _)| p.len() >= path.len() && p[..path.len()] == path[..])
            .map(|(p, f)| (p[path.len()..].to_vec(), f))
            .collect();
        let old = self.swap_in(addr, v, t);
        self.drop_except(&old, t, &parts);
        for (_, f) in &parts {
            self.emit(&format!("store i1 false, ptr {f}"));
        }
    }

    /// Puts the new value `v` into the place `addr` and cleans up the old one.
    fn replace_at(&mut self, addr: &str, v: &str, t: &Ty) {
        let old = self.swap_in(addr, v, t);
        self.drop_at(&old, t);
    }

    /// Puts `v` into the place `addr`; gives the address of the old value. The place
    /// always holds a whole value, also when cleaning up the old one panics.
    fn swap_in(&mut self, addr: &str, v: &str, t: &Ty) -> String {
        if !self.ctx.needs_drop(t) {
            self.store(addr, v, t);
            return addr.to_string();
        }
        let old = self.alloca(t, "old");
        self.copy_mem(&old, addr, t);
        self.store(addr, v, t);
        old
    }

    /// Cleans up the temporaries from `mark` on that nobody took.
    fn drop_temps_from(&mut self, mark: usize) {
        if self.terminated {
            return;
        }
        for (a, t, flag) in self.temps[mark.min(self.temps.len())..].to_vec().into_iter().rev() {
            self.if_flag(&flag, |g| g.drop_at(&a, &t));
        }
    }

    fn end_temps(&mut self, mark: usize) {
        self.drop_temps_from(mark);
        self.temps.truncate(mark);
    }

    /// A new value (at `addr`) that must be cleaned up at the end of the statement unless something takes it.
    fn temp(&mut self, addr: &str, t: &Ty) {
        if !self.ctx.needs_drop(t) {
            return;
        }
        let flag = self.flag_alloca();
        self.cleanup_at(addr, t, &flag);
        self.emit(&format!("store i1 true, ptr {flag}"));
        self.temps.push((addr.to_string(), t.clone(), flag));
    }

    fn is_temp(&self, addr: &str) -> bool {
        self.temps.iter().any(|(a, ..)| a == addr)
    }

    /// The value at `v` is taken by a variable, field, call...: if it is a temporary, it is no longer cleaned up here.
    fn claim(&mut self, v: &str, t: &Ty) {
        if !self.ctx.needs_drop(t) {
            return;
        }
        for (a, _, flag) in self.temps.clone() {
            if a == v {
                self.emit(&format!("store i1 false, ptr {flag}"));
            }
        }
    }

    /// `unwrap`, `or`, `try`, `match` take a `Result`/`Option`: whether its data now belongs to the code here
    /// (a new value, or a variable given away) and not to a variable that still has it.
    fn consume(&mut self, e: &Spanned<Expr>, addr: &str, t: &Ty) -> bool {
        if self.is_temp(addr) {
            self.claim(addr, t);
            return true;
        }
        let e = match &e.0 {
            Expr::Own(inner) => inner,
            _ => e,
        };
        self.info.moves.contains(&(e.1.start, e.1.end))
    }

    /// The value of a variable is given away here (`own x`, `return x`): the variable no longer cleans it up.
    fn moved(&mut self, var: &Var, span: &Span) {
        if let Some(f) = &var.flag {
            if self.info.moves.contains(&(span.start, span.end)) {
                self.emit(&format!("store i1 false, ptr {f}"));
            }
        }
    }

    /// Cleans up the value at `addr`.
    fn drop_at(&mut self, addr: &str, t: &Ty) {
        if !self.ctx.needs_drop(t) {
            return;
        }
        // Out of a packed struct first, like Rust.
        let addr = &self.aligned(addr, t);
        let name = self.helper("drop", t);
        self.emit_unwinding(&format!("call void {name}(ptr {addr})"));
    }

    /// A function the native compiler makes for a type (`drop`, `copy`, `write`), made in this module.
    fn helper(&mut self, kind: &str, t: &Ty) -> String {
        let name = format!("#{kind}.{}", mangle(t));
        self.st.helpers.entry(name.clone()).or_insert((kind.to_string(), t.clone()));
        symbol(&name)
    }

    /// A copy of the value at `src` in `dst` with its own heap memory (`x.copy()`).
    fn deep_copy(&mut self, dst: &str, src: &str, t: &Ty) {
        if !self.ctx.needs_clone(t) {
            self.copy_mem(dst, src, t);
            return;
        }
        if self.unaligned.contains(dst) || self.unaligned.contains(src) {
            let (s, d) = (self.aligned(src, t), self.alloca(t, "aligned"));
            self.deep_copy(&d, &s, t);
            self.copy_mem(dst, &d, t);
            return;
        }
        let name = self.helper("copy", t);
        self.emit_unwinding(&format!("call void {name}(ptr {dst}, ptr {src})"));
    }

    /// `x := value` / `T x = value`.
    fn bind_new(&mut self, name: &str, value: &Spanned<Expr>, declared: Option<&Spanned<TypeExpr>>) -> R<()> {
        let hint = declared.and_then(|d| self.ty_of(&d.0));
        if let Some(t @ Ty::Slice(_)) = &hint {
            // `i32[] p = list;`: a slice of all its elements.
            let v = self.slice_value(value, t)?;
            let slot = self.declare(name, t);
            self.store(&slot, &v, t);
            return Ok(());
        }
        let (v, t) = self.expr_with(value, hint)?;
        if let Some(d) = declared {
            if self.ty_of(&d.0).as_ref() != Some(&t) {
                return self.fail(&d.1, "a variable of this type");
            }
        }
        if t == Ty::Void {
            return self.fail(&value.1, "this value");
        }
        if t.is_mem() {
            let var = self.declare_mem(name, &t);
            let borrow = self.is_borrow(value);
            self.bind_mem(&var, &v, borrow);
        } else {
            let slot = self.declare(name, &t);
            self.store(&slot, &v, &t);
        }
        Ok(())
    }

    // ----- statements ---------------------------------------------------

    fn block(&mut self, block: &Block) -> R<()> {
        self.push_scope();
        let mut ok = Ok(());
        for s in block {
            if self.stmt(s).is_err() {
                ok = Err(());
            }
        }
        self.pop_scope();
        ok
    }

    /// One statement; the new values it made and nobody took are cleaned up at its end.
    fn stmt(&mut self, s: &Spanned<Stmt>) -> R<()> {
        let mark = self.temps.len();
        let r = self.stmt_inner(s);
        self.end_temps(mark);
        r
    }

    fn stmt_inner(&mut self, (stmt, span): &Spanned<Stmt>) -> R<()> {
        match stmt {
            Stmt::Let { name, value, ty, .. } => self.bind_new(&name.0, value, ty.as_ref())?,
            Stmt::Const { name, value, ty } => {
                if let Some(n) = const_int(&value.0, &self.ctx.consts) {
                    // Usable as an array length (`i32[N]`).
                    self.env.push((name.0.clone(), Ty::Num(n)));
                }
                self.bind_new(&name.0, value, Some(ty))?
            }
            Stmt::Uninit { ty, name, .. } => {
                let Some(t) = self.ty_of(&ty.0).filter(|t| *t != Ty::Void) else {
                    return self.fail(&ty.1, "a variable of this type");
                };
                if t.is_mem() {
                    self.declare_mem(&name.0, &t);
                } else {
                    self.declare(&name.0, &t);
                }
            }
            Stmt::LetTuple { names, value } => {
                let (addr, t) = self.expr(value)?;
                let Ty::Tuple(items) = t else { return self.fail(&value.1, "this value") };
                let whole = Ty::Tuple(items.clone());
                let tl = self.ll(&whole);
                // The names own the elements now, not the tuple.
                self.claim(&addr, &whole);
                let mut unnamed = Vec::new();
                for (i, ((_, name), it)) in names.iter().zip(&items).enumerate() {
                    let a = self.tmp();
                    self.emit(&format!("{a} = getelementptr {tl}, ptr {addr}, i32 0, i32 {i}"));
                    if name.0 == "_" {
                        unnamed.push((a, it));
                        continue;
                    }
                    if it.is_mem() {
                        let var = self.declare_mem(&name.0, it);
                        self.bind_mem(&var, &a, false);
                    } else {
                        let v = self.load(&a, it);
                        let slot = self.declare(&name.0, it);
                        self.store(&slot, &v, it);
                    }
                }
                // Nobody keeps the elements taken as `_`.
                for (a, it) in unnamed {
                    self.drop_at(&a, it);
                }
            }
            Stmt::Asm { template, operands } => self.inline_asm(template, operands)?,
            Stmt::Assign { target, value } => {
                if target.is_plain_var() {
                    let Some(var) = self.var(&target.root.0) else { return self.fail(&target.root.1, "this variable") };
                    let through = self.info.write_through.contains(&(target.root.1.start, target.root.1.end));
                    let v = match &var.t {
                        // `p = list;` with `mut i32[] p`
                        Ty::Slice(_) => self.slice_value(value, &var.t)?,
                        t => self.expr_with(value, Some(t.clone()))?.0,
                    };
                    if var.t.is_mem() && var.by_ref && !through && var.backing.is_some() {
                        let borrow = self.is_borrow(value);
                        // The old value (if the variable owns one) is cleaned up first.
                        self.drop_var(&var);
                        self.bind_mem(&var, &v, borrow);
                    } else {
                        let addr = self.var_addr(&var);
                        self.replace_at(&addr, &v, &var.t);
                    }
                } else if self.info.kept_borrows.contains(&(value.1.start, value.1.end)) {
                    // `e.p = mut other;` with `&'a mut Player p;`: the field borrows `other` now.
                    let place = match &value.0 {
                        Expr::MutOf(x) => (**x).clone(),
                        _ => value.clone(),
                    };
                    let (v, _) = self.addr_of(&place)?;
                    let Some(Seg::Field(f)) = target.path.last() else { return self.fail(&target.root.1, "this field") };
                    let parent = Place { root: target.root.clone(), path: target.path[..target.path.len() - 1].to_vec() };
                    let (b, bt) = self.place_addr(&parent)?;
                    let (slot, _) = self.field_slot(&b, &bt, f)?;
                    self.emit(&format!("store ptr {v}, ptr {slot}"));
                } else {
                    let hint = self.static_ty(&target.to_expr());
                    let (v, _) = self.expr_with(value, hint)?;
                    let (addr, t) = self.place_addr(target)?;
                    self.replace_place(target, &addr, &v, &t);
                }
            }
            // Known here: only one of the blocks is compiled.
            Stmt::If { cond: (Expr::HasTrait(w), _), then_block, else_block } => {
                let Some((_, t)) = self.env.iter().find(|(n, _)| *n == w.param.0).cloned() else { return self.fail(&w.param.1, "this question about a type") };
                if w.traits.iter().all(|tr| self.ctx.has_trait(&t, &tr.0)) {
                    self.block(then_block)?;
                } else if let Some(b) = else_block {
                    self.block(b)?;
                }
            }
            Stmt::If { cond, then_block, else_block } => {
                let c = self.cond(cond)?;
                let then_l = self.new_label("then");
                let else_l = self.new_label("else");
                let end = self.new_label("endif");
                self.term(&format!("br i1 {c}, label %{then_l}, label %{}", if else_block.is_some() { &else_l } else { &end }));
                self.start(&then_l);
                let a = self.block(then_block);
                self.br(&end);
                let b = match else_block {
                    Some(e) => {
                        self.start(&else_l);
                        let b = self.block(e);
                        self.br(&end);
                        b
                    }
                    None => Ok(()),
                };
                self.start(&end);
                a.and(b)?;
            }
            Stmt::While { cond, body } => {
                let head = self.new_label("while");
                let body_l = self.new_label("body");
                let end = self.new_label("endwhile");
                self.start(&head);
                let c = self.cond(cond)?;
                self.term(&format!("br i1 {c}, label %{body_l}, label %{end}"));
                self.start(&body_l);
                self.loops.push((end.clone(), head.clone(), self.scopes.len(), self.temps.len()));
                let r = self.block(body);
                self.loops.pop();
                self.br(&head);
                self.start(&end);
                r?;
            }
            Stmt::DoWhile { body, cond } => {
                let body_l = self.new_label("do");
                let test = self.new_label("dotest");
                let end = self.new_label("enddo");
                self.start(&body_l);
                self.loops.push((end.clone(), test.clone(), self.scopes.len(), self.temps.len()));
                let r = self.block(body);
                self.loops.pop();
                self.start(&test);
                let c = self.cond(cond)?;
                self.term(&format!("br i1 {c}, label %{body_l}, label %{end}"));
                self.start(&end);
                r?;
            }
            Stmt::For { init, cond, step, body } => {
                self.push_scope();
                let r = self.for_loop(init, cond, step, body);
                self.pop_scope();
                r?;
            }
            Stmt::Foreach { var, iter: ForeachIter::Range { lo, hi, inclusive }, body, .. } => {
                self.push_scope();
                let r = self.range_loop(var, lo, hi, *inclusive, body);
                self.pop_scope();
                r?;
            }
            Stmt::Foreach { var, iter: ForeachIter::Items((Expr::Var(n), _)), body, .. } if self.pack.as_ref().is_some_and(|p| p.0 == *n) => {
                self.pack_loop(var, body)?;
            }
            Stmt::Foreach { var, iter: ForeachIter::Items(items), body, mutable } => {
                self.push_scope();
                let r = self.items_loop(var, items, *mutable, body);
                self.pop_scope();
                r?;
            }
            Stmt::Break | Stmt::Continue => {
                let Some((brk, cont, depth, mark)) = self.loops.last().cloned() else { return Ok(()) };
                self.drop_temps_from(mark);
                self.drop_scopes_from(depth);
                self.br(if matches!(stmt, Stmt::Break) { &brk } else { &cont });
            }
            Stmt::Return(v) => match v {
                Some(e) => {
                    let (x, t) = if self.sig.how == Ret::Borrow && !self.sig.ret.is_mem() {
                        // `return this.values[i];` in a `mut i32 fn`: its address.
                        self.ret_addr(e)?
                    } else if let t @ Ty::Slice(_) = self.sig.ret.clone() {
                        // `return this.items;` in a `T[] fn`: the slice of the array.
                        (self.slice_value(e, &t)?, t)
                    } else {
                        self.expr_with(e, Some(self.sig.ret.clone()))?
                    };
                    if self.sig.how == Ret::Sret {
                        self.store("%ret", &x, &t);
                    }
                    self.drop_temps_from(0);
                    self.drop_scopes_from(0);
                    match self.sig.how {
                        Ret::Sret => self.term("ret void"),
                        Ret::Borrow => self.term(&format!("ret ptr {x}")),
                        Ret::Value if t == Ty::Void => self.term("ret void"),
                        Ret::Value => {
                            let ll = self.ll(&t);
                            self.term(&format!("ret {ll} {x}"));
                        }
                    }
                }
                None => {
                    self.drop_temps_from(0);
                    self.drop_scopes_from(0);
                    let line = if self.sig.ret == Ty::Void { "ret void".to_string() } else { format!("ret {} 0", self.ll(&self.sig.ret)) };
                    self.term(&line);
                }
            },
            Stmt::Expr(e) => {
                self.expr(e)?;
            }
            Stmt::Unsafe(b) | Stmt::Block(b) => self.block(b)?,
            // Ran when the program was compiled.
            Stmt::ConstBlock(_) | Stmt::Func(_) => {}
            Stmt::Match { value, arms } => self.match_stmt(value, arms, span)?,
            Stmt::Value(e) => self.give_arm_value(e)?,
            Stmt::DerefAssign { target, value } => {
                // `*p = v`, `(*p).x = v`: writes where the pointer points.
                let hint = self.static_ty(target);
                let (v, _) = self.expr_with(value, hint)?;
                let (addr, t) = self.addr_of(target)?;
                self.replace_at(&addr, &v, &t);
            }
        }
        Ok(())
    }

    fn for_loop(&mut self, init: &[Spanned<Stmt>], cond: &Option<Spanned<Expr>>, step: &[Spanned<Stmt>], body: &Block) -> R<()> {
        for s in init {
            self.stmt(s)?;
        }
        let head = self.new_label("for");
        let body_l = self.new_label("forbody");
        let step_l = self.new_label("forstep");
        let end = self.new_label("endfor");
        self.start(&head);
        match cond {
            Some(c) => {
                let c = self.cond(c)?;
                self.term(&format!("br i1 {c}, label %{body_l}, label %{end}"));
            }
            None => self.br(&body_l),
        }
        self.start(&body_l);
        self.loops.push((end.clone(), step_l.clone(), self.scopes.len(), self.temps.len()));
        let r = self.block(body);
        self.loops.pop();
        self.start(&step_l);
        for s in step {
            self.stmt(s)?;
        }
        self.br(&head);
        self.start(&end);
        r
    }

    fn range_loop(&mut self, var: &Spanned<String>, lo: &Spanned<Expr>, hi: &Spanned<Expr>, inclusive: bool, body: &Block) -> R<()> {
        let (lo_v, t) = self.expr(lo)?;
        let (hi_v, _) = self.expr(hi)?;
        let Ty::Int(_, signed) = t else { return self.fail(&lo.1, "this range") };
        let ll = self.ll(&t);
        let counter = self.alloca(&t, "i");
        self.emit(&format!("store {ll} {lo_v}, ptr {counter}"));
        let cmp = match (inclusive, signed.signed()) {
            (true, true) => "sle",
            (true, false) => "ule",
            (false, true) => "slt",
            (false, false) => "ult",
        };
        let first = self.tmp();
        self.emit(&format!("{first} = icmp {cmp} {ll} {lo_v}, {hi_v}"));
        let body_l = self.new_label("each");
        let next = self.new_label("eachnext");
        let end = self.new_label("endeach");
        self.term(&format!("br i1 {first}, label %{body_l}, label %{end}"));
        self.start(&body_l);
        let i = self.tmp();
        self.emit(&format!("{i} = load {ll}, ptr {counter}"));
        self.push_scope();
        let slot = self.declare(&var.0, &t);
        self.emit(&format!("store {ll} {i}, ptr {slot}"));
        self.loops.push((end.clone(), next.clone(), self.scopes.len(), self.temps.len()));
        let r = self.block(body);
        self.loops.pop();
        self.pop_scope();
        self.start(&next);
        // The end is compared before `i` grows, so the counter never overflows.
        let cur = self.tmp();
        self.emit(&format!("{cur} = load {ll}, ptr {counter}"));
        let limit = if inclusive {
            hi_v.clone()
        } else {
            let l = self.tmp();
            self.emit(&format!("{l} = sub {ll} {hi_v}, 1"));
            l
        };
        let last = self.tmp();
        self.emit(&format!("{last} = icmp eq {ll} {cur}, {limit}"));
        let grow = self.new_label("eachgrow");
        self.term(&format!("br i1 {last}, label %{end}, label %{grow}"));
        self.start(&grow);
        let nx = self.tmp();
        self.emit(&format!("{nx} = add {ll} {cur}, 1"));
        self.emit(&format!("store {ll} {nx}, ptr {counter}"));
        self.br(&body_l);
        self.start(&end);
        r
    }

    /// `foreach (x in a)`, `foreach (mut x in a)` over an array or a slice.
    /// `foreach (a in args)` over a pack: the body once for each value, with
    /// the pack's type parameter standing for that value's type.
    fn pack_loop(&mut self, var: &Spanned<String>, body: &Block) -> R<()> {
        let Some((name, tname, n)) = self.pack.clone() else { return Ok(()) };
        let end = self.new_label("endpack");
        let mut r = Ok(());
        for i in 0..n {
            let next = self.new_label("packnext");
            let Some(v) = self.var(&format!("{name}#{i}")) else { return self.fail(&var.1, "this loop") };
            self.env.insert(0, (tname.clone(), v.t.clone()));
            self.push_scope();
            self.scopes.last_mut().unwrap().insert(var.0.clone(), Var { flag: None, ..v });
            self.loops.push((end.clone(), next.clone(), self.scopes.len(), self.temps.len()));
            let ri = self.block(body);
            self.loops.pop();
            self.pop_scope();
            self.env.remove(0);
            self.start(&next);
            if ri.is_err() {
                r = ri;
            }
        }
        self.start(&end);
        r
    }

    fn items_loop(&mut self, var: &Spanned<String>, items: &Spanned<Expr>, mutable: bool, body: &Block) -> R<()> {
        let (p, len, el) = if self.info.iter_calls.contains(&(items.1.start, items.1.end)) {
            // `impl Iterable`: the loop goes through `x.iter()`.
            let (a, t) = self.addr_of(items)?;
            let Some((key, env)) = self.method_target(&t, "iter") else { return self.fail(&items.1, "a loop over this value") };
            let Some((name, sig)) = self.resolve(&key, env) else { return self.fail(&items.1, "a loop over this value") };
            let (v, vt) = self.emit_call(&name, &sig, vec![format!("ptr {a}")], &items.1)?;
            self.view_of(v, vt, &items.1)?
        } else {
            self.view(items)?
        };
        let el_ll = self.ll(&el);
        let counter = self.alloca(&I64, "i");
        self.emit(&format!("store i64 0, ptr {counter}"));
        let head = self.new_label("items");
        let body_l = self.new_label("item");
        let next = self.new_label("itemnext");
        let end = self.new_label("enditems");
        self.start(&head);
        let i = self.tmp();
        self.emit(&format!("{i} = load i64, ptr {counter}"));
        let c = self.tmp();
        self.emit(&format!("{c} = icmp slt i64 {i}, {len}"));
        self.term(&format!("br i1 {c}, label %{body_l}, label %{end}"));
        self.start(&body_l);
        let a = self.tmp();
        self.emit(&format!("{a} = getelementptr {el_ll}, ptr {p}, i64 {i}"));
        self.push_scope();
        if el.is_mem() {
            let v = self.declare_mem(&var.0, &el);
            self.bind_mem(&v, &a, true);
        } else if mutable {
            // Changes go to the element itself.
            self.scopes.last_mut().unwrap().insert(var.0.clone(), Var { slot: a.clone(), t: el.clone(), by_ref: false, backing: None, flag: None });
        } else {
            let v = self.load(&a, &el);
            let slot = self.declare(&var.0, &el);
            self.store(&slot, &v, &el);
        }
        self.loops.push((end.clone(), next.clone(), self.scopes.len(), self.temps.len()));
        let r = self.block(body);
        self.loops.pop();
        self.pop_scope();
        self.start(&next);
        let i2 = self.tmp();
        self.emit(&format!("{i2} = load i64, ptr {counter}"));
        let i3 = self.tmp();
        self.emit(&format!("{i3} = add i64 {i2}, 1"));
        self.emit(&format!("store i64 {i3}, ptr {counter}"));
        self.br(&head);
        self.start(&end);
        r
    }

    fn cond(&mut self, e: &Spanned<Expr>) -> R<String> {
        let mark = self.temps.len();
        let r = self.expr(e);
        self.end_temps(mark);
        let (v, t) = r?;
        if t != Ty::Bool {
            return self.fail(&e.1, "this condition");
        }
        Ok(v)
    }

    // ----- enums, Option, Result ----------------------------------------

    /// The variants of an enum or `Result` type: (tag type, variants).
    fn variants_of(&self, t: &Ty) -> Option<(Ty, Vec<VariantLayout>)> {
        match t {
            Ty::Enum(..) => Some(self.ctx.layout(t)),
            Ty::Result(ok, err) => Some((
                Ty::Bool,
                vec![
                    VariantLayout { name: "Ok".into(), tag: 1, first: 1, fields: vec![(None, (**ok).clone())] },
                    VariantLayout { name: "Err".into(), tag: 0, first: 2, fields: vec![(None, (**err).clone())] },
                ],
            )),
            _ => None,
        }
    }

    fn tag_const(tag: &Ty, v: i128) -> String {
        match tag {
            Ty::Bool => (if v != 0 { "true" } else { "false" }).into(),
            Ty::Int(bits, _) => Self::int_const(v as u128, *bits),
            _ => v.to_string(),
        }
    }

    /// Loads the tag of the enum / `Result` at `addr`.
    fn load_tag(&mut self, addr: &str, t: &Ty) -> (String, Ty) {
        let (tag, _) = self.variants_of(t).expect("an enum");
        let (tl, gl) = (self.ll(t), self.ll(&tag));
        let (a, v) = (self.tmp(), self.tmp());
        self.emit(&format!("{a} = getelementptr {tl}, ptr {addr}, i32 0, i32 0"));
        self.emit(&format!("{v} = load {gl}, ptr {a}"));
        (v, tag)
    }

    /// Whether the value at `addr` is the variant `name` (an `i1`).
    fn is_variant(&mut self, addr: &str, t: &Ty, name: &str) -> String {
        let (_, vs) = self.variants_of(t).expect("an enum");
        let v = vs.iter().find(|v| v.name == name).expect("variant");
        let (tag, tt) = self.load_tag(addr, t);
        let c = self.tmp();
        let ll = self.ll(&tt);
        self.emit(&format!("{c} = icmp eq {ll} {tag}, {}", Self::tag_const(&tt, v.tag)));
        c
    }

    /// Address and type of data field `i` of variant `name`.
    fn variant_field(&mut self, addr: &str, t: &Ty, name: &str, i: usize) -> (String, Ty) {
        let (_, vs) = self.variants_of(t).expect("an enum");
        let v = vs.into_iter().find(|v| v.name == name).expect("variant");
        let tl = self.ll(t);
        let a = self.tmp();
        self.emit(&format!("{a} = getelementptr {tl}, ptr {addr}, i32 0, i32 {}", v.first + i));
        (a, v.fields[i].1.clone())
    }

    /// Writes variant `name` with data `vals` into `addr`.
    fn write_variant(&mut self, addr: &str, t: &Ty, name: &str, vals: &[(String, Ty)]) {
        let (tag, vs) = self.variants_of(t).expect("an enum");
        let v = vs.iter().find(|v| v.name == name).expect("variant");
        let (tl, gl) = (self.ll(t), self.ll(&tag));
        let a = self.tmp();
        self.emit(&format!("{a} = getelementptr {tl}, ptr {addr}, i32 0, i32 0"));
        self.emit(&format!("store {gl} {}, ptr {a}", Self::tag_const(&tag, v.tag)));
        for (i, (val, vt)) in vals.iter().enumerate() {
            let f = self.tmp();
            self.emit(&format!("{f} = getelementptr {tl}, ptr {addr}, i32 0, i32 {}", v.first + i));
            self.store(&f, val, vt);
        }
    }

    /// `Color::Red`, `Shape::Circle(2.0)`, `Shape::Rect { w = 1.0, h = 2.0 }`, `Some(x)`, `None`.
    /// The type the checker found for `None` or another variant of a generic enum
    /// written without its type.
    fn variant_ty(&self, span: &Span) -> Option<Ty> {
        self.info.variant_types.get(&(span.start, span.end)).and_then(|t| self.ty_of(t))
    }

    fn variant_expr(&mut self, ty: &Spanned<String>, targs: &[Spanned<TypeExpr>], variant: &Spanned<String>, args: &VariantArgs, hint: Option<Ty>, span: &Span) -> R<(String, Ty)> {
        if self.info.enum_statics.contains_key(&(span.start, span.end)) {
            let VariantArgs::Tuple(a, _) = args else { return self.fail(span, "this function of an enum") };
            return self.enum_static(a, span);
        }
        if variant.0 == "from" {
            // `Status::from(n)`: the variant with that number, or an error.
            let VariantArgs::Tuple(a, _) = args else { return self.fail(span, "this function of an enum") };
            let Some(et) = self.named_ty(&ty.0).filter(|t| matches!(t, Ty::Enum(..))) else { return self.fail(span, "this function of an enum") };
            let (v, vt) = self.expr(&a[0])?;
            let n = self.cast(&v, &vt, &I64);
            let (tag_ty, vs) = self.ctx.layout(&et);
            let (mut found, mut tag) = ("false".to_string(), "0".to_string());
            for var in &vs {
                let (c, f, s) = (self.tmp(), self.tmp(), self.tmp());
                self.emit(&format!("{c} = icmp eq i64 {n}, {}", var.tag));
                self.emit(&format!("{f} = or i1 {found}, {c}"));
                self.emit(&format!("{s} = select i1 {c}, i64 {}, i64 {tag}", var.tag));
                (found, tag) = (f, s);
            }
            let rt = Ty::Result(Box::new(et.clone()), Box::new(Ty::Str));
            let res = self.alloca(&rt, "from");
            let tl = self.ll(&rt);
            let tag = self.cast(&tag, &I64, &tag_ty);
            let msg = self.str_const(&format!("the number is not a value of {}", ty.0));
            let (f0, f1, f2) = (self.tmp(), self.tmp(), self.tmp());
            self.emit(&format!("{f0} = getelementptr {tl}, ptr {res}, i32 0, i32 0"));
            self.emit(&format!("store i1 {found}, ptr {f0}"));
            self.emit(&format!("{f1} = getelementptr {tl}, ptr {res}, i32 0, i32 1, i32 0"));
            let gl = self.ll(&tag_ty);
            self.emit(&format!("store {gl} {tag}, ptr {f1}"));
            self.emit(&format!("{f2} = getelementptr {tl}, ptr {res}, i32 0, i32 2"));
            self.emit(&format!("store {{ ptr, i64 }} {msg}, ptr {f2}"));
            return Ok((res, rt));
        }
        let Some((decl, ..)) = self.ctx.enums.get(&ty.0).cloned() else { return self.fail(span, "this enum") };
        let Some(vdecl) = decl.variants.iter().find(|v| v.name.0 == variant.0).cloned() else {
            // `Shape::unit()` – a function of the enum.
            let VariantArgs::Tuple(a, _) = args else { return self.fail(span, "this function of an enum") };
            let name = format!("{}::{}", ty.0, variant.0);
            let Some(sig) = self.ctx.fns.get(&name).cloned() else {
                // With type parameters, of its own or of the enum.
                return self.call(&enum_fn_path(ty, targs, variant, span), a, span, hint);
            };
            let mut vals = Vec::new();
            for (a, (m, t)) in a.iter().zip(&sig.params) {
                vals.push(self.arg(a, *m, t)?);
            }
            return self.emit_call(&name, &sig, vals, span);
        };
        // The type: written, not generic, or known from the context.
        let mut t = if decl.generics.is_empty() {
            Some(Ty::Enum(ty.0.clone(), Vec::new()))
        } else if !targs.is_empty() {
            match targs.iter().map(|a| self.ty_of(&a.0)).collect::<Option<Vec<_>>>() {
                Some(a) => Some(Ty::Enum(ty.0.clone(), a)),
                None => return self.fail(span, "this type argument"),
            }
        } else {
            hint.filter(|h| matches!(h, Ty::Enum(n, _) if *n == ty.0)).or_else(|| self.variant_ty(span))
        };
        // The data in the order of the declaration.
        let data: Vec<&Spanned<Expr>> = match (args, &vdecl.data) {
            (VariantArgs::None, _) => Vec::new(),
            (VariantArgs::Tuple(a, _), _) => a.iter().collect(),
            (VariantArgs::Named(a), VariantData::Named(fs)) => {
                let mut out = Vec::new();
                for f in fs {
                    match a.iter().find(|(n, _)| n.0 == f.name.0) {
                        Some((_, e)) => out.push(e),
                        None => return self.fail(span, "this value"),
                    }
                }
                out
            }
            _ => return self.fail(span, "this value"),
        };
        let hints: Vec<Option<Ty>> = match &t {
            Some(t) => {
                let (_, vs) = self.ctx.layout(t);
                let v = vs.into_iter().find(|v| v.name == variant.0).unwrap();
                v.fields.into_iter().map(|(_, t)| Some(t)).collect()
            }
            None => vec![None; data.len()],
        };
        let mut vals = Vec::new();
        for (e, h) in data.iter().zip(hints) {
            // `Some(this.items[i])` in an `Option` that keeps a borrow: the address.
            if let Some(Ty::Ptr(_)) = &h {
                if self.info.kept_borrows.contains(&(e.1.start, e.1.end)) {
                    let place = match &e.0 {
                        Expr::MutOf(x) => (**x).clone(),
                        _ => (*e).clone(),
                    };
                    let (a, t) = self.addr_of(&place)?;
                    if h.as_ref() == Some(&t) {
                        // `Some(this.vals[i])` with `V` = `&i32`: copied, it is a borrow itself.
                        vals.push((self.load(&a, &t), t));
                    } else {
                        vals.push((a, Ty::Ptr(Box::new(t))));
                    }
                    continue;
                }
            }
            if let Some(s @ Ty::Slice(_)) = &h {
                // `Some(list)` in an `Option<T[]>`: the slice of its elements.
                vals.push((self.slice_value(e, s)?, s.clone()));
                continue;
            }
            vals.push(self.expr_with(e, h)?);
        }
        if t.is_none() {
            // `Some(5)`: the type parameters from the data.
            let params: Vec<String> = decl.generics.iter().map(|g| g.name.0.clone()).collect();
            let mut env = Vec::new();
            if let VariantData::Tuple(ts) = &vdecl.data {
                for (te, (_, vt)) in ts.iter().zip(&vals) {
                    unify(self.ctx, &te.0, vt, &params, &mut env);
                }
            }
            match params.iter().map(|p| env.iter().find(|(n, _)| n == p).map(|(_, t)| t.clone())).collect::<Option<Vec<_>>>() {
                Some(a) => t = Some(Ty::Enum(ty.0.clone(), a)),
                None => return self.fail(span, "a value whose type is not written (write it: `Option<i32> x = None;`)"),
            }
        }
        let t = t.unwrap();
        let a = self.alloca(&t, "enum");
        self.write_variant(&a, &t, &variant.0, &vals);
        Ok((a, t))
    }

    /// `Ok(v)` / `Err(e)`: the `Result` type comes from the context.
    fn result_expr(&mut self, ok: bool, args: &[Spanned<Expr>], hint: Option<Ty>, span: &Span) -> R<(String, Ty)> {
        let Some(t @ Ty::Result(..)) = hint else {
            return self.fail(span, "a `Result` whose type is not known here");
        };
        let name = if ok { "Ok" } else { "Err" };
        let (_, vs) = self.variants_of(&t).unwrap();
        let ft = vs.iter().find(|v| v.name == name).unwrap().fields[0].1.clone();
        let a = self.alloca(&t, "result");
        let Some(arg) = args.first() else {
            // `Ok()` of a `Result<void, E>`.
            if ft != Ty::Void {
                return self.fail(span, "this value");
            }
            self.write_variant(&a, &t, name, &[]);
            return Ok((a, t));
        };
        let v = self.expr_with(arg, Some(ft))?;
        self.write_variant(&a, &t, name, &[v]);
        Ok((a, t))
    }

    /// `try x`: the value of `Ok` / `Some`; an `Err` / `None` is returned at once.
    fn try_expr(&mut self, inner: &Spanned<Expr>, span: &Span) -> R<(String, Ty)> {
        let (addr, t) = self.expr(inner)?;
        let owned = self.consume(inner, &addr, &t);
        let (good, bad) = match &t {
            Ty::Result(..) => ("Ok", "Err"),
            Ty::Enum(n, _) if n == "Option" => ("Some", "None"),
            _ => return self.fail(span, "`try` on this value"),
        };
        let ret = self.sig.ret.clone();
        let fits = match (&t, &ret) {
            (Ty::Result(_, e1), Ty::Result(_, e2)) => e1 == e2,
            (Ty::Enum(..), Ty::Enum(n, _)) => n == "Option",
            _ => false,
        };
        if !fits || self.sig.how != Ret::Sret {
            return self.fail(span, "`try` in this function");
        }
        let c = self.is_variant(&addr, &t, good);
        let (cont, fail) = (self.new_label("tryok"), self.new_label("tryfail"));
        self.term(&format!("br i1 {c}, label %{cont}, label %{fail}"));
        self.start(&fail);
        let vals = if bad == "Err" {
            let (a, et) = self.variant_field(&addr, &t, "Err", 0);
            let v = self.load(&a, &et);
            vec![(v, et)]
        } else {
            Vec::new()
        };
        self.write_variant("%ret", &ret, bad, &vals);
        self.drop_temps_from(0);
        self.drop_scopes_from(0);
        self.term("ret void");
        self.start(&cont);
        let (a, vt) = self.variant_field(&addr, &t, good, 0);
        if vt == Ty::Void {
            return Ok(("0".into(), Ty::Void));
        }
        // `try s.get()` of an `Option` that keeps a borrow: the borrowed value.
        if let (Ty::Ptr(inner), true) = (&vt, self.info.kept_borrows.contains(&(span.start, span.end))) {
            let p = self.load(&a, &vt);
            let inner = (**inner).clone();
            let v = if inner.is_mem() { p } else { self.load(&p, &inner) };
            return Ok((v, inner));
        }
        if owned && vt.is_mem() {
            self.temp(&a, &vt);
        }
        Ok((self.load(&a, &vt), vt))
    }

    /// `match (value) { ... }`: the arms borrow the data of the value (of a
    /// `Result`, they take it: it is cleaned up where the arm ends).
    fn match_stmt(&mut self, value: &Spanned<Expr>, arms: &[MatchArm], span: &Span) -> R<()> {
        let (addr, t) = self.addr_of(value)?;
        // A `Result` is used up; so is a temporary (`match (it.next())`): its
        // data belongs to the names of the arm, the rest is cleaned up there.
        let owned = (matches!(t, Ty::Result(..)) || self.is_temp(&addr)) && self.consume(value, &addr, &t);
        let Some((tag_ty, vs)) = self.variants_of(&t) else { return self.fail(span, "`match` on this value") };
        let (tag, _) = self.load_tag(&addr, &t);
        let end = self.new_label("endmatch");
        // The patterns of an arm without names share its code, each one with names has its own.
        let ways: Vec<(&MatchArm, Vec<&Pattern>, String)> = arms.iter().flat_map(|a| a.ways().into_iter().map(move |w| (a, w))).map(|(a, w)| (a, w, self.new_label("arm"))).collect();
        let rest = ways.iter().find(|(_, w, _)| w.iter().any(|p| p.name.0 == "_")).map(|(.., l)| l.clone());
        let default = rest.clone().unwrap_or_else(|| self.new_label("nomatch"));
        let mut cases: Vec<(i128, String)> = Vec::new();
        for (_, way, l) in &ways {
            for v in vs.iter().filter(|v| way.iter().any(|p| p.name.0 == v.name)) {
                if !cases.iter().any(|(t, _)| *t == v.tag) {
                    cases.push((v.tag, l.clone()));
                }
            }
        }
        let gl = self.ll(&tag_ty);
        let list: Vec<String> = cases.iter().map(|(v, l)| format!("{gl} {}, label %{l}", Self::tag_const(&tag_ty, *v))).collect();
        self.term(&format!("switch {gl} {tag}, label %{default} [ {} ]", list.join(" ")));
        let mut ok = Ok(());
        for (arm, way, l) in &ways {
            self.start(l);
            self.push_scope();
            // The case is known when there is one pattern (and it is not `_`).
            let known = if let [p] = way[..] { vs.iter().find(|v| v.name == p.name.0).map(|v| (v, p)) } else { None };
            if let Some((v, p)) = known {
                let binds: Vec<(usize, &Spanned<String>)> = match &p.bindings {
                    PatBinds::None => Vec::new(),
                    PatBinds::Tuple(names) => names.iter().enumerate().collect(),
                    PatBinds::Named(names) => names.iter().filter_map(|n| v.fields.iter().position(|(f, _)| f.as_deref() == Some(n.0.as_str())).map(|i| (i, n))).collect(),
                };
                if owned {
                    // Data the arm does not take is cleaned up here.
                    for i in 0..v.fields.len() {
                        if binds.iter().any(|(k, n)| *k == i && n.0 != "_") {
                            continue;
                        }
                        let (a, ft) = self.variant_field(&addr, &t, &v.name, i);
                        self.drop_at(&a, &ft);
                    }
                }
                for (i, name) in binds {
                    if name.0 == "_" {
                        continue;
                    }
                    let (a, ft) = self.variant_field(&addr, &t, &v.name, i);
                    // `Some(v)` of an `Option` that keeps a borrow: `v` is that borrow.
                    if let Ty::Ptr(inner) = &ft {
                        if self.info.kept_borrows.contains(&(name.1.start, name.1.end)) {
                            let p = self.load(&a, &ft);
                            let slot = self.alloca_ptr(&format!("v.{}", ll_name(&name.0)));
                            self.emit(&format!("store ptr {p}, ptr {slot}"));
                            let var = Var { slot, t: (**inner).clone(), by_ref: true, backing: None, flag: None };
                            self.scopes.last_mut().unwrap().insert(name.0.clone(), var);
                            continue;
                        }
                    }
                    if ft.is_mem() {
                        let var = self.declare_mem(&name.0, &ft);
                        self.bind_mem(&var, &a, true);
                        if let (true, Some(f)) = (owned, &var.flag) {
                            self.emit(&format!("store i1 true, ptr {f}"));
                        }
                    } else {
                        let x = self.load(&a, &ft);
                        let slot = self.declare(&name.0, &ft);
                        self.store(&slot, &x, &ft);
                    }
                }
            } else if owned {
                self.drop_at(&addr, &t);
            }
            if self.block(&arm.body).is_err() {
                ok = Err(());
            }
            self.pop_scope();
            self.br(&end);
        }
        if rest.is_none() {
            self.start(&default);
            self.term("unreachable");
        }
        self.start(&end);
        ok
    }

    /// `match (value) { ... }` that gives a value: every arm puts it into one place
    /// (`Stmt::Value`), or leaves. A borrow gives the address of what it lends.
    fn match_value(&mut self, value: &Spanned<Expr>, arms: &[MatchArm], hint: Option<Ty>, span: &Span) -> R<(String, Ty)> {
        let hint = hint.or_else(|| self.info.match_types.get(&(span.start, span.end)).and_then(|t| self.ty_of(t)));
        self.arm_values.push(ArmValue { hint, lent: self.info.lent_matches.contains(&(span.start, span.end)), out: None });
        let done = self.match_stmt(value, arms, span);
        let v = self.arm_values.pop().expect("pushed above");
        done?;
        let Some((slot, t)) = v.out else {
            // Every arm left: nothing after it runs.
            self.term("unreachable");
            self.no_value = true;
            return Ok(("undef".to_string(), v.hint.unwrap_or(Ty::Bool)));
        };
        self.no_value = false;
        if v.lent {
            let p = self.tmp();
            self.emit(&format!("{p} = load ptr, ptr {slot}"));
            return Ok((p, t));
        }
        if t.is_mem() {
            self.temp(&slot, &t);
        }
        Ok((slot, t))
    }

    /// The value of an arm goes to the place of its `match`.
    fn give_arm_value(&mut self, e: &Spanned<Expr>) -> R<()> {
        let (hint, lent) = self.arm_values.last().map(|v| (v.hint.clone(), v.lent)).expect("inside a `match` with a value");
        self.no_value = false;
        let (v, t) = if lent {
            self.ret_addr(e)?
        } else if let Some(t @ (Ty::Slice(_) | Ty::Str)) = &hint {
            // A `List` lent as a slice, a `String` lent as a `string`.
            (self.slice_value(e, t)?, t.clone())
        } else {
            self.expr_with(e, hint)?
        };
        if self.terminated || self.no_value && matches!(e.0, Expr::Match { .. }) {
            // `_ => panic(...)`, or a `match` whose arms all leave: no value.
            return Ok(());
        }
        let out = self.arm_values.last().and_then(|v| v.out.clone());
        let (slot, of) = match out {
            Some(o) => o,
            None => {
                let slot = if lent { self.alloca_ptr("match") } else { self.alloca(&t, "match") };
                self.arm_values.last_mut().expect("as above").out = Some((slot.clone(), t.clone()));
                (slot, t.clone())
            }
        };
        if of != t {
            return self.fail(&e.1, "arms of `match` with different types");
        }
        if lent {
            self.emit(&format!("store ptr {v}, ptr {slot}"));
        } else {
            self.store(&slot, &v, &t);
        }
        Ok(())
    }

    /// `Day::count()`, `E::fromIndex(i)` (`E` a type parameter: the enum it is here).
    fn enum_static(&mut self, args: &[Spanned<Expr>], span: &Span) -> R<(String, Ty)> {
        let (method, src, is_param) = self.info.enum_statics[&(span.start, span.end)].clone();
        let t = if is_param {
            match self.env.iter().find(|(n, _)| *n == src) {
                Some((_, t @ Ty::Enum(..))) => t.clone(),
                _ => return self.fail(span, "this function of an enum"),
            }
        } else {
            match self.named_ty(&src) {
                Some(t @ Ty::Enum(..)) => t,
                _ => return self.fail(span, "this function of an enum"),
            }
        };
        let (tag_ty, vs) = self.ctx.layout(&t);
        if method == "count" {
            return Ok((vs.len().to_string(), USIZE));
        }
        let (v, vt) = self.expr(&args[0])?;
        let i = self.to_i64(&v, &vt);
        let bad = self.tmp();
        self.emit(&format!("{bad} = icmp uge i64 {i}, {}", vs.len()));
        let (no, ok) = (self.new_label("badindex"), self.new_label("goodindex"));
        self.term(&format!("br i1 {bad}, label %{no}, label %{ok}"));
        self.start(&no);
        let Ty::Enum(ename, _) = &t else { unreachable!() };
        let buf = self.new_text();
        self.push_lit(&buf, &format!("{ename} has no variant at index "));
        self.write_value(&buf, &i, &I64, span)?;
        let (p, l) = (self.load_field(&buf, 0), self.load_field(&buf, 1));
        let at = self.at(span);
        self.rt("declare void @flint_runtime_error(ptr, i64, ptr)");
        self.emit_unwinding(&format!("call void @flint_runtime_error(ptr {p}, i64 {l}, ptr {at})"));
        self.term("unreachable");
        self.start(&ok);
        let mut tag = "0".to_string();
        for (k, var) in vs.iter().enumerate() {
            let (c, x) = (self.tmp(), self.tmp());
            self.emit(&format!("{c} = icmp eq i64 {i}, {k}"));
            self.emit(&format!("{x} = select i1 {c}, i64 {}, i64 {tag}", var.tag));
            tag = x;
        }
        let tag = self.cast(&tag, &I64, &tag_ty);
        let a = self.alloca(&t, "enum");
        let (tl, gl) = (self.ll(&t), self.ll(&tag_ty));
        let f = self.tmp();
        self.emit(&format!("{f} = getelementptr {tl}, ptr {a}, i32 0, i32 0"));
        self.emit(&format!("store {gl} {tag}, ptr {f}"));
        Ok((a, t))
    }

    /// `(Status)n`: the variant with that number, or the default variant.
    fn int_to_enum(&mut self, v: &str, from: &Ty, t: &Ty) -> String {
        let (tag_ty, vs) = self.ctx.layout(t);
        let n = self.cast(v, from, &I64);
        let default = self.ctx.enums[match t {
            Ty::Enum(n, _) => n,
            _ => unreachable!(),
        }]
        .0
        .default
        .clone();
        let start = default.and_then(|d| vs.iter().find(|v| v.name == d.0)).map(|v| v.tag).unwrap_or(vs[0].tag);
        let mut r = start.to_string();
        for v in &vs {
            let (c, s) = (self.tmp(), self.tmp());
            self.emit(&format!("{c} = icmp eq i64 {n}, {}", v.tag));
            self.emit(&format!("{s} = select i1 {c}, i64 {}, i64 {r}", v.tag));
            r = s;
        }
        let tag = self.cast(&r, &I64, &tag_ty);
        let a = self.alloca(t, "enum");
        let (tl, gl) = (self.ll(t), self.ll(&tag_ty));
        let f = self.tmp();
        self.emit(&format!("{f} = getelementptr {tl}, ptr {a}, i32 0, i32 0"));
        self.emit(&format!("store {gl} {tag}, ptr {f}"));
        a
    }

    /// Built-in methods of `Option` and `Result`: `isSome`, `isNone`, `isOk`, `isErr`, `or`, `unwrap`, `expect`.
    fn builtin_method(&mut self, recv: &Spanned<Expr>, method: &str, args: &[Spanned<Expr>], span: &Span) -> R<(String, Ty)> {
        let (addr, t) = self.addr_of(recv)?;
        let (good, is_option) = match &t {
            Ty::Result(..) => ("Ok", false),
            Ty::Enum(n, _) if n == "Option" => ("Some", true),
            _ => return self.fail(span, "this built-in method"),
        };
        match method {
            "isSome" | "isNone" | "isOk" | "isErr" => {
                let c = self.is_variant(&addr, &t, good);
                if method == "isNone" || method == "isErr" {
                    let r = self.tmp();
                    self.emit(&format!("{r} = xor i1 {c}, true"));
                    return Ok((r, Ty::Bool));
                }
                Ok((c, Ty::Bool))
            }
            "unwrap" | "expect" if args.len() == (method == "expect") as usize => {
                // The message is made first, also when nothing is wrong (like Rust).
                let text = match args.first() {
                    Some(a) => {
                        let (v, vt) = self.expr(a)?;
                        match self.text_parts(&v, &vt) {
                            Some(parts) => Some(parts),
                            None => return self.fail(&a.1, "this message"),
                        }
                    }
                    None => None,
                };
                self.hold(recv, &(addr.clone(), t.clone()));
                let c = self.is_variant(&addr, &t, good);
                let bad = self.tmp();
                self.emit(&format!("{bad} = xor i1 {c}, true"));
                let problem = if is_option { "the value is `None`" } else { "the result is an error" };
                match text {
                    None => self.panic_if(&bad, &format!("panic: `unwrap()` failed: {problem}"), span),
                    Some(parts) => self.expect_failed(&bad, parts, &addr, &t, problem, &args[0], span)?,
                }
                let owned = self.consume(recv, &addr, &t);
                let (a, vt) = self.variant_field(&addr, &t, good, 0);
                // `m.get(k).unwrap()` of an `Option` that keeps a borrow: the borrowed value.
                if let Ty::Ptr(inner) = &vt {
                    if self.info.kept_borrows.contains(&(span.start, span.end)) {
                        let p = self.load(&a, &vt);
                        let inner = (**inner).clone();
                        if inner.is_mem() {
                            return Ok((p, inner));
                        }
                        return Ok((self.load(&p, &inner), inner));
                    }
                }
                if owned && vt.is_mem() {
                    self.temp(&a, &vt);
                }
                Ok((self.load(&a, &vt), vt))
            }
            "or" if args.len() == 1 => {
                let owned = self.consume(recv, &addr, &t);
                let c = self.is_variant(&addr, &t, good);
                let (yes, no, end) = (self.new_label("oryes"), self.new_label("orno"), self.new_label("orend"));
                self.term(&format!("br i1 {c}, label %{yes}, label %{no}"));
                self.start(&yes);
                let (a, vt) = self.variant_field(&addr, &t, good, 0);
                let va = self.load(&a, &vt);
                let from_a = self.cur.clone();
                self.br(&end);
                self.start(&no);
                // `m.get(k).or(other)` of an `Option` that keeps a borrow: where `other` is.
                let kept = self.info.kept_borrows.contains(&(span.start, span.end));
                let vb = match &vt {
                    Ty::Ptr(_) if kept => {
                        let place = match &args[0].0 {
                            Expr::MutOf(x) => (**x).clone(),
                            _ => args[0].clone(),
                        };
                        self.addr_of(&place)?.0
                    }
                    Ty::Slice(_) => self.slice_value(&args[0], &vt)?,
                    _ => self.expr_with(&args[0], Some(vt.clone()))?.0,
                };
                if self.ctx.needs_drop(&vt) {
                    if !owned {
                        return self.fail(span, "`or` on a borrowed value");
                    }
                    self.claim(&vb, &vt);
                }
                let from_b = self.cur.clone();
                self.br(&end);
                self.start(&end);
                let r = self.tmp();
                let ll = self.ctx.val_ll(&vt);
                self.emit(&format!("{r} = phi {ll} [ {va}, %{from_a} ], [ {vb}, %{from_b} ]"));
                if let (Ty::Ptr(inner), true) = (&vt, kept) {
                    let inner = (**inner).clone();
                    if inner.is_mem() {
                        return Ok((r, inner));
                    }
                    return Ok((self.load(&r, &inner), inner));
                }
                if vt.is_mem() {
                    // The result lives in one place, whichever value it is.
                    let a = self.alloca(&vt, "or");
                    self.copy_mem(&a, &r, &vt);
                    self.temp(&a, &vt);
                    return Ok((a, vt));
                }
                Ok((r, vt))
            }
            _ => self.fail(span, "this built-in method"),
        }
    }

    /// `.expect(message)`: stops the program with the message and the reason when `bad` is true.
    #[allow(clippy::too_many_arguments)]
    fn expect_failed(&mut self, bad: &str, (p, l): (String, String), addr: &str, t: &Ty, problem: &str, msg: &Spanned<Expr>, span: &Span) -> R<()> {
        let (stop, ok) = (self.new_label("panic"), self.new_label("ok"));
        self.term(&format!("br i1 {bad}, label %{stop}, label %{ok}"));
        self.start(&stop);
        // The error itself is shown when it is a number or a text.
        let error = match t {
            Ty::Result(_, e) if self.is_text(e) || matches!(**e, Ty::Int(..) | Ty::F32 | Ty::F64 | Ty::Bool | Ty::Char) => Some((**e).clone()),
            _ => None,
        };
        let (p, l) = match (&msg.0, error) {
            // Known when compiling: nothing is put together, so it needs no heap.
            (Expr::Str(m), None) => {
                let m = format!("{m} ({problem})");
                (self.st.string(&m), m.len().to_string())
            }
            (_, error) => {
                let buf = self.new_text();
                self.push_bytes(&buf, &p, &l);
                match error {
                    Some(et) => {
                        self.push_lit(&buf, " (the result is the error `");
                        let (a, _) = self.variant_field(addr, t, "Err", 0);
                        let v = self.load(&a, &et);
                        self.write_value(&buf, &v, &et, span)?;
                        self.push_lit(&buf, "`)");
                    }
                    None => self.push_lit(&buf, &format!(" ({problem})")),
                }
                (self.load_field(&buf, 0), self.load_field(&buf, 1))
            }
        };
        let at = self.at(span);
        self.rt("declare void @flint_panic_text(ptr, i64, ptr)");
        self.emit_unwinding(&format!("call void @flint_panic_text(ptr {p}, i64 {l}, ptr {at})"));
        self.term("unreachable");
        self.start(&ok);
        Ok(())
    }

    /// The name of the variant of a data-less enum, for `print`.
    fn enum_name_ptr(&mut self, addr: &str, t: &Ty) -> String {
        let (tag, tt) = self.load_tag(addr, t);
        let (_, vs) = self.ctx.layout(t);
        let ll = self.ll(&tt);
        let mut r = "null".to_string();
        for v in &vs {
            let s = self.st.string(&v.name);
            let (c, x) = (self.tmp(), self.tmp());
            self.emit(&format!("{c} = icmp eq {ll} {tag}, {}", Self::tag_const(&tt, v.tag)));
            self.emit(&format!("{x} = select i1 {c}, ptr {s}, ptr {r}"));
            r = x;
        }
        r
    }

    // ----- text and the heap ------------------------------------------

    fn rt(&mut self, decl: &str) {
        self.st.decls.insert(decl.to_string());
    }

    fn string_ty(&self) -> Ty {
        Ty::Struct(H_STRING.to_string())
    }

    fn is_text(&self, t: &Ty) -> bool {
        matches!(t, Ty::Str | Ty::Writer) || matches!(t, Ty::Struct(n) if n == H_STRING) || self.ctx.fixed_string(t).is_some()
    }

    /// A text literal as a `string` value.
    fn str_const(&mut self, text: &str) -> String {
        let g = self.st.string(text);
        format!("{{ ptr {g}, i64 {} }}", text.len())
    }

    /// The bytes and length of a text (`string`, `String`, `Writer`).
    fn text_parts(&mut self, v: &str, t: &Ty) -> Option<(String, String)> {
        let (p, l) = (self.tmp(), self.tmp());
        if *t == Ty::Str {
            self.emit(&format!("{p} = extractvalue {{ ptr, i64 }} {v}, 0"));
            self.emit(&format!("{l} = extractvalue {{ ptr, i64 }} {v}, 1"));
            return Some((p, l));
        }
        if !self.is_text(t) {
            return None;
        }
        if self.ctx.fixed_string(t).is_some() {
            let tl = self.ll(t);
            let c = self.tmp();
            self.emit(&format!("{p} = getelementptr {tl}, ptr {v}, i32 0, i32 0"));
            self.emit(&format!("{c} = getelementptr {tl}, ptr {v}, i32 0, i32 1"));
            self.emit(&format!("{l} = load i64, ptr {c}"));
            return Some((p, l));
        }
        let (pa, la) = (self.tmp(), self.tmp());
        self.emit(&format!("{pa} = getelementptr {{ ptr, i64, i64 }}, ptr {v}, i32 0, i32 0"));
        self.emit(&format!("{p} = load ptr, ptr {pa}"));
        self.emit(&format!("{la} = getelementptr {{ ptr, i64, i64 }}, ptr {v}, i32 0, i32 1"));
        self.emit(&format!("{l} = load i64, ptr {la}"));
        Some((p, l))
    }

    /// A text as a `string` value (`{ ptr, i64 }`).
    fn as_str(&mut self, v: &str, t: &Ty) -> Option<String> {
        if *t == Ty::Str {
            return Some(v.to_string());
        }
        let (p, l) = self.text_parts(v, t)?;
        let (s1, s2) = (self.tmp(), self.tmp());
        self.emit(&format!("{s1} = insertvalue {{ ptr, i64 }} poison, ptr {p}, 0"));
        self.emit(&format!("{s2} = insertvalue {{ ptr, i64 }} {s1}, i64 {l}, 1"));
        Some(s2)
    }

    /// Field `i` (0 data, 1 length, 2 capacity) of a `String`/`List`.
    fn heap_field(&mut self, addr: &str, i: usize) -> String {
        let a = self.tmp();
        self.emit(&format!("{a} = getelementptr {{ ptr, i64, i64 }}, ptr {addr}, i32 0, i32 {i}"));
        a
    }

    fn load_field(&mut self, addr: &str, i: usize) -> String {
        let a = self.heap_field(addr, i);
        let r = self.tmp();
        self.emit(&format!("{r} = load {}, ptr {a}", if i == 0 { "ptr" } else { "i64" }));
        r
    }

    /// An empty `String` (in this function's frame).
    fn new_text(&mut self) -> String {
        // (a `#![noStd]` program has no `String`, whose memory is the same)
        let a = self.alloca(&Ty::Writer, "text");
        self.emit(&format!("store {{ ptr, i64, i64 }} zeroinitializer, ptr {a}"));
        a
    }

    /// A text that was built is a new `String` (capacity = length, like the interpreter).
    fn finish_text(&mut self, a: &str) -> (String, Ty) {
        let l = self.load_field(a, 1);
        let c = self.heap_field(a, 2);
        self.emit(&format!("store i64 {l}, ptr {c}"));
        let t = self.string_ty();
        self.temp(a, &t);
        (a.to_string(), t)
    }

    fn push_bytes(&mut self, out: &str, p: &str, l: &str) {
        self.rt("declare void @flint_str_push(ptr, ptr, i64)");
        self.emit(&format!("call void @flint_str_push(ptr {out}, ptr {p}, i64 {l})"));
    }

    fn push_lit(&mut self, out: &str, text: &str) {
        if text.is_empty() {
            return;
        }
        let g = self.st.string(text);
        self.push_bytes(out, &g, &text.len().to_string());
    }

    /// The size of a value of type `t` in bytes (a constant).
    fn size_of(&self, t: &Ty) -> String {
        format!("ptrtoint (ptr getelementptr ({}, ptr null, i32 1) to i64)", self.ctx.ll_field(t))
    }

    /// The alignment of a type in bytes (a constant): where it lies after one byte.
    fn align_of(&self, t: &Ty) -> String {
        format!("ptrtoint (ptr getelementptr ({{ i8, {} }}, ptr null, i32 0, i32 1) to i64)", self.ctx.ll_field(t))
    }

    /// Calls `f` with the address of every element of `data[0..len]`.
    fn each_elem(&mut self, data: &str, len: &str, el: &Ty, mut f: impl FnMut(&mut Self, &str) -> R<()>) -> R<()> {
        let counter = self.alloca(&I64, "k");
        self.emit(&format!("store i64 0, ptr {counter}"));
        let (head, body, end) = (self.new_label("elems"), self.new_label("elem"), self.new_label("endelems"));
        self.start(&head);
        let k = self.tmp();
        self.emit(&format!("{k} = load i64, ptr {counter}"));
        let c = self.tmp();
        self.emit(&format!("{c} = icmp slt i64 {k}, {len}"));
        self.term(&format!("br i1 {c}, label %{body}, label %{end}"));
        self.start(&body);
        let a = self.tmp();
        let ell = self.ll(el);
        self.emit(&format!("{a} = getelementptr {ell}, ptr {data}, i64 {k}"));
        let r = f(self, &a);
        let k2 = self.tmp();
        self.emit(&format!("{k2} = add i64 {k}, 1"));
        self.emit(&format!("store i64 {k2}, ptr {counter}"));
        self.br(&head);
        self.start(&end);
        r
    }

    /// The small runtime of a `#![noStd]` program cannot write numbers with decimals yet.
    fn no_std_float<T>(&mut self, t: &Ty, span: &Span) -> R<T> {
        // The value in the call of `format` when there is one, not the place in std/fmt.fl.
        let floats = self.info.pack_types.iter().filter(|(_, t)| matches!(t, crate::types::Type::F32 | crate::types::Type::F64));
        let given = floats.map(|(s, _)| s.0..s.1).filter(|s| !self.loc(s).starts_with("std/")).min_by_key(|s| s.start);
        let mut d = Diag::new(given.unwrap_or(span.clone()), format!("a `#![noStd]` program cannot write numbers with decimals yet, and a value of its `format` is `{}`", mangle(t)));
        d.help("write whole numbers instead, e.g. hundredths: `format(\"{0}.{1:D2}\", c / 100, c % 100)`");
        self.errs.push(d);
        Err(())
    }

    /// Adds the text of a value (like `print` shows it) to the `String` at `out`.
    fn write_value(&mut self, out: &str, v: &str, t: &Ty, span: &Span) -> R<()> {
        match t {
            Ty::Int(128, signed) => {
                let (hi, lo) = self.halves(v, t);
                let f = if signed.signed() { "flint_str_i128" } else { "flint_str_u128" };
                self.rt(&format!("declare void @{f}(ptr, i64, i64)"));
                self.emit(&format!("call void @{f}(ptr {out}, i64 {hi}, i64 {lo})"));
            }
            Ty::Int(_, Sg::I | Sg::Isize) => {
                let x = self.cast(v, t, &I64);
                self.rt("declare void @flint_str_i64(ptr, i64)");
                self.emit(&format!("call void @flint_str_i64(ptr {out}, i64 {x})"));
            }
            Ty::Int(_, Sg::U | Sg::Usize) => {
                let x = self.cast(v, t, &Ty::Int(64, Sg::U));
                self.rt("declare void @flint_str_u64(ptr, i64)");
                self.emit(&format!("call void @flint_str_u64(ptr {out}, i64 {x})"));
            }
            Ty::F32 | Ty::F64 if self.ctx.no_std => return self.no_std_float(t, span),
            Ty::F32 | Ty::F64 => {
                let x = self.cast(v, t, &Ty::F64);
                self.rt("declare void @flint_str_f64(ptr, double, i32)");
                self.emit(&format!("call void @flint_str_f64(ptr {out}, double {x}, i32 {})", (*t == Ty::F32) as i32));
            }
            Ty::Bool => {
                self.rt("declare void @flint_str_bool(ptr, i1)");
                self.emit(&format!("call void @flint_str_bool(ptr {out}, i1 {v})"));
            }
            Ty::Char => {
                self.rt("declare void @flint_str_char(ptr, i32)");
                self.emit(&format!("call void @flint_str_char(ptr {out}, i32 {v})"));
            }
            _ if self.is_text(t) => {
                let (p, l) = self.text_parts(v, t).unwrap();
                self.push_bytes(out, &p, &l);
            }
            Ty::Struct(_) | Ty::Enum(..) if self.method_target(t, "write").is_some() => {
                // `impl Printable`: its `write` adds the text.
                let (key, env) = self.method_target(t, "write").unwrap();
                let Some((name, sig)) = self.resolve(&key, env) else { return self.fail(span, "printing this") };
                self.emit_call(&name, &sig, vec![format!("ptr {v}"), format!("ptr {out}")], span)?;
            }
            Ty::Enum(n, _) if !self.ctx.has_data(n) => {
                let p = self.enum_name_ptr(v, t);
                self.rt("declare void @flint_str_pushz(ptr, ptr)");
                self.emit(&format!("call void @flint_str_pushz(ptr {out}, ptr {p})"));
            }
            // An `Option` that keeps a borrow (`list.first()`): the borrowed value.
            Ty::Ptr(inner) => {
                let x = self.behind(v, inner);
                self.write_value(out, &x, inner, span)?;
            }
            Ty::Slice(_) => {
                let a = self.alloca(t, "slice");
                self.emit(&format!("store {{ ptr, i64 }} {v}, ptr {a}"));
                let name = self.helper("write", t);
                self.emit_unwinding(&format!("call void {name}(ptr {out}, ptr {a})"));
            }
            Ty::Tuple(_) | Ty::Array(..) | Ty::Enum(..) | Ty::Result(..) => {
                let name = self.helper("write", t);
                self.emit_unwinding(&format!("call void {name}(ptr {out}, ptr {v})"));
            }
            Ty::Void => {}
            _ => return self.fail(span, "printing this"),
        }
        Ok(())
    }

    /// The body of `#write.T`: `(1, 2)`, `[1, 2]`, `Some(3)`, `Rect { w = 2, h = 3 }`, `Ok(1)`.
    fn write_body(&mut self, out: &str, v: &str, t: &Ty, span: &Span) -> R<()> {
        match t {
            Ty::Tuple(items) => {
                self.push_lit(out, "(");
                let tl = self.ll(t);
                for (i, it) in items.iter().enumerate() {
                    if i > 0 {
                        self.push_lit(out, ", ");
                    }
                    let a = self.tmp();
                    self.emit(&format!("{a} = getelementptr {tl}, ptr {v}, i32 0, i32 {i}"));
                    let x = self.load(&a, it);
                    self.write_value(out, &x, it, span)?;
                }
                self.push_lit(out, ")");
            }
            Ty::Array(..) | Ty::Slice(_) => {
                let val = if let Ty::Slice(_) = t { self.load(v, t) } else { v.to_string() };
                let (p, len, el) = self.view_of(val, t.clone(), span)?;
                self.push_lit(out, "[");
                let first = self.alloca(&Ty::Bool, "first");
                self.emit(&format!("store i1 true, ptr {first}"));
                self.each_elem(&p, &len, &el, |g, a| {
                    let f = g.load(&first, &Ty::Bool);
                    let (sep, go) = (g.new_label("sep"), g.new_label("nosep"));
                    g.term(&format!("br i1 {f}, label %{go}, label %{sep}"));
                    g.start(&sep);
                    g.push_lit(out, ", ");
                    g.br(&go);
                    g.start(&go);
                    g.emit(&format!("store i1 false, ptr {first}"));
                    let x = g.load(a, &el);
                    g.write_value(out, &x, &el, span)
                })?;
                self.push_lit(out, "]");
            }
            Ty::Enum(..) | Ty::Result(..) => {
                let (tag_ty, vs) = self.variants_of(t).unwrap();
                let named: Vec<bool> = match t {
                    Ty::Enum(n, _) => self.ctx.enums[n].0.variants.iter().map(|v| matches!(v.data, VariantData::Named(_))).collect(),
                    _ => vec![false, false],
                };
                let (tag, _) = self.load_tag(v, t);
                let end = self.new_label("endwrite");
                let gl = self.ll(&tag_ty);
                for (vi, var) in vs.iter().enumerate() {
                    let (yes, no) = (self.new_label("variant"), self.new_label("next"));
                    let c = self.tmp();
                    self.emit(&format!("{c} = icmp eq {gl} {tag}, {}", Self::tag_const(&tag_ty, var.tag)));
                    self.term(&format!("br i1 {c}, label %{yes}, label %{no}"));
                    self.start(&yes);
                    self.push_lit(out, &var.name);
                    let tuple = !named[vi] && !var.fields.is_empty();
                    if tuple || (matches!(t, Ty::Result(..))) {
                        self.push_lit(out, "(");
                    } else if named[vi] {
                        self.push_lit(out, " { ");
                    }
                    for (i, (fname, ft)) in var.fields.iter().enumerate() {
                        if i > 0 {
                            self.push_lit(out, ", ");
                        }
                        if let (true, Some(n)) = (named[vi], fname) {
                            self.push_lit(out, &format!("{n} = "));
                        }
                        if *ft != Ty::Void {
                            let (a, _) = self.variant_field(v, t, &var.name, i);
                            let x = self.load(&a, ft);
                            self.write_value(out, &x, ft, span)?;
                        }
                    }
                    if tuple || (matches!(t, Ty::Result(..))) {
                        self.push_lit(out, ")");
                    } else if named[vi] {
                        self.push_lit(out, " }");
                    }
                    self.br(&end);
                    self.start(&no);
                }
                self.br(&end);
                self.start(&end);
            }
            _ => return self.fail(span, "printing this"),
        }
        Ok(())
    }

    /// The body of `#drop.T`: cleans up the value at `p`.
    fn drop_body(&mut self, p: &str, t: &Ty, span: &Span) -> R<()> {
        match t {
            Ty::Struct(n) => {
                if self.ctx.drop_types.contains(&self.ctx.template(n)) {
                    // `impl Drop`: its `drop` runs first, then the fields are cleaned up.
                    let Some((key, env)) = self.method_target(t, "drop") else { return self.fail(span, "this `drop`") };
                    let Some((name, sig)) = self.resolve(&key, env) else { return self.fail(span, "this `drop`") };
                    if self.ctx.keeps_fields(n) {
                        self.emit_call(&name, &sig, vec![format!("ptr {p}")], span)?;
                        return Ok(());
                    }
                    let fields = self.sfield_types(n);
                    let mark = self.temps.len();
                    self.fields_as_temps(p, t, &fields);
                    self.emit_call(&name, &sig, vec![format!("ptr {p}")], span)?;
                    self.end_temps_in_order(mark);
                    return Ok(());
                }
                if self.ctx.keeps_fields(n) {
                    return Ok(());
                }
                let fields = self.sfield_types(n);
                let mark = self.temps.len();
                self.fields_as_temps(p, t, &fields);
                self.end_temps_in_order(mark);
            }
            Ty::Tuple(items) => {
                let mark = self.temps.len();
                self.fields_as_temps(p, t, items);
                self.end_temps_in_order(mark);
            }
            Ty::Array(el, n) => {
                let el = (**el).clone();
                self.each_elem(p, &n.to_string(), &el, |g, a| {
                    g.drop_at(a, &el);
                    Ok(())
                })?;
            }
            Ty::Enum(..) | Ty::Result(..) => self.each_variant_field(p, t, Ctx::needs_drop, |g, a, ft| {
                g.drop_at(a, ft);
                Ok(())
            })?,
            _ => {}
        }
        Ok(())
    }

    /// Calls `f` for every field (for which `which` holds) of the variant the value at `p` is.
    fn each_variant_field(&mut self, p: &str, t: &Ty, which: fn(&Ctx, &Ty) -> bool, mut f: impl FnMut(&mut Self, &str, &Ty) -> R<()>) -> R<()> {
        let (tag_ty, vs) = self.variants_of(t).unwrap();
        let (tag, _) = self.load_tag(p, t);
        let end = self.new_label("endvariants");
        let gl = self.ll(&tag_ty);
        let mut r = Ok(());
        for var in &vs {
            if !var.fields.iter().any(|(_, ft)| which(self.ctx, ft)) {
                continue;
            }
            let (yes, no) = (self.new_label("variant"), self.new_label("next"));
            let c = self.tmp();
            self.emit(&format!("{c} = icmp eq {gl} {tag}, {}", Self::tag_const(&tag_ty, var.tag)));
            self.term(&format!("br i1 {c}, label %{yes}, label %{no}"));
            self.start(&yes);
            for (i, (_, ft)) in var.fields.iter().enumerate() {
                if which(self.ctx, ft) {
                    let (a, _) = self.variant_field(p, t, &var.name, i);
                    if f(self, &a, ft).is_err() {
                        r = Err(());
                    }
                }
            }
            self.br(&end);
            self.start(&no);
        }
        self.br(&end);
        self.start(&end);
        r
    }

    /// The body of `#copy.T`: a copy of the value at `src` in `dst` with its own heap memory.
    fn copy_body(&mut self, dst: &str, src: &str, t: &Ty, span: &Span) -> R<()> {
        if self.ctx.clones_itself(t) {
            // `impl Clone`: its `copy` makes the new value right in its place.
            let Some((key, env)) = self.method_target(t, "copy") else { return self.fail(span, "this `copy`") };
            let Some((name, sig)) = self.resolve(&key, env) else { return self.fail(span, "this `copy`") };
            if sig.how != Ret::Sret {
                let this = if t.is_mem() { format!("ptr {src}") } else { format!("{} {}", self.ll(t), self.load(src, t)) };
                let (v, _) = self.emit_call(&name, &sig, vec![this], span)?;
                self.store(dst, &v, t);
                return Ok(());
            }
            self.declare_fn(&name, &sig);
            let at = match &sig.track {
                Some(own) => format!(", ptr {}", self.at(own)),
                None => String::new(),
            };
            self.emit_unwinding(&format!("call {} {}(ptr {dst}, ptr {src}{at})", sig.ret_ll(self.ctx), symbol(&name)));
            return Ok(());
        }
        self.copy_mem(dst, src, t);
        let tl = self.ll(t);
        match t {
            Ty::Struct(n) => {
                for (i, (_, ft)) in self.ctx.sfields(n).iter().enumerate() {
                    if self.ctx.needs_clone(ft) {
                        let (d, s) = (self.tmp(), self.tmp());
                        self.emit(&format!("{d} = getelementptr {tl}, ptr {dst}, i32 0, i32 {i}"));
                        self.emit(&format!("{s} = getelementptr {tl}, ptr {src}, i32 0, i32 {i}"));
                        self.deep_copy(&d, &s, ft);
                    }
                }
            }
            Ty::Tuple(items) => {
                for (i, ft) in items.iter().enumerate() {
                    if self.ctx.needs_clone(ft) {
                        let (d, s) = (self.tmp(), self.tmp());
                        self.emit(&format!("{d} = getelementptr {tl}, ptr {dst}, i32 0, i32 {i}"));
                        self.emit(&format!("{s} = getelementptr {tl}, ptr {src}, i32 0, i32 {i}"));
                        self.deep_copy(&d, &s, ft);
                    }
                }
            }
            Ty::Array(el, n) => {
                let el = (**el).clone();
                let ell = self.ll(&el);
                self.each_elem(src, &n.to_string(), &el, |g, a| {
                    let (x, y, k, d) = (g.tmp(), g.tmp(), g.tmp(), g.tmp());
                    g.emit(&format!("{x} = ptrtoint ptr {a} to i64"));
                    g.emit(&format!("{y} = ptrtoint ptr {src} to i64"));
                    g.emit(&format!("{k} = sub i64 {x}, {y}"));
                    g.emit(&format!("{d} = getelementptr i8, ptr {dst}, i64 {k}"));
                    let _ = &ell;
                    g.deep_copy(&d, a, &el);
                    Ok(())
                })?;
            }
            Ty::Enum(..) | Ty::Result(..) => self.each_variant_field(src, t, Ctx::needs_clone, |g, a, ft| {
                let (x, y, k, d) = (g.tmp(), g.tmp(), g.tmp(), g.tmp());
                g.emit(&format!("{x} = ptrtoint ptr {a} to i64"));
                g.emit(&format!("{y} = ptrtoint ptr {src} to i64"));
                g.emit(&format!("{k} = sub i64 {x}, {y}"));
                g.emit(&format!("{d} = getelementptr i8, ptr {dst}, i64 {k}"));
                g.deep_copy(&d, a, ft);
                Ok(())
            })?,
            _ => return self.fail(span, "copying this"),
        }
        Ok(())
    }

    /// Adds `text` (a format text written out) with `args` to the `String` at `out`.
    fn format_into(&mut self, out: &str, args: &[Spanned<Expr>], span: &Span) -> R<()> {
        let Some((first, rest)) = args.split_first() else { return self.fail(span, "this format") };
        let Expr::Str(text) = &first.0 else { return self.fail(&first.1, "a format text that is not written out") };
        let Ok(pieces) = crate::format::parse(text) else { return self.fail(&first.1, "this format text") };
        let mut vals = Vec::new();
        for a in rest {
            vals.push(self.expr(a)?);
        }
        for p in pieces {
            match p {
                crate::format::Piece::Text(t) => self.push_lit(out, &t),
                crate::format::Piece::Hole { index, align, spec } => {
                    let Some((mut v, mut t)) = vals.get(index).cloned() else { return self.fail(&first.1, "this format text") };
                    // A borrow `&T` prints its value.
                    while let Ty::Ptr(inner) = t {
                        v = self.behind(&v, &inner);
                        t = *inner;
                    }
                    let start = if align != 0 { Some(self.load_field(out, 1)) } else { None };
                    match (spec, &t) {
                        (None, _) => self.write_value(out, &v, &t, span)?,
                        (Some(sp), Ty::Int(bits, signed)) => {
                            let (hi, lo) = self.halves(&v, &t);
                            self.rt("declare void @flint_str_fmt_int(ptr, i64, i64, i32, i32, i32, i32)");
                            let digits = sp.digits.map(|d| d as i64).unwrap_or(-1);
                            self.emit(&format!("call void @flint_str_fmt_int(ptr {out}, i64 {hi}, i64 {lo}, i32 {}, i32 {bits}, i32 {}, i32 {digits})", signed.signed() as i32, sp.letter as u32));
                        }
                        (Some(sp), Ty::F32 | Ty::F64) => {
                            let x = self.cast(&v, &t, &Ty::F64);
                            self.rt("declare void @flint_str_fmt_float(ptr, double, i32, i32)");
                            let digits = sp.digits.map(|d| d as i64).unwrap_or(-1);
                            self.emit(&format!("call void @flint_str_fmt_float(ptr {out}, double {x}, i32 {}, i32 {digits})", sp.letter as u32));
                        }
                        _ => return self.fail(span, "this format"),
                    }
                    if let Some(s) = start {
                        self.rt("declare void @flint_str_align(ptr, i64, i64)");
                        self.emit(&format!("call void @flint_str_align(ptr {out}, i64 {s}, i64 {align})"));
                    }
                }
            }
        }
        Ok(())
    }

    /// `panic(text)`, `panic(format, args...)`: stops the program.
    fn panic_call(&mut self, args: &[Spanned<Expr>], span: &Span) -> R<(String, Ty)> {
        let (p, l) = if args.len() == 1 {
            let (v, t) = self.expr(&args[0])?;
            // A text is given as it is: a `#![noStd]` program has nothing to build one with.
            match self.text_parts(&v, &t) {
                Some(parts) => parts,
                None => {
                    let buf = self.new_text();
                    self.write_value(&buf, &v, &t, &args[0].1)?;
                    (self.load_field(&buf, 0), self.load_field(&buf, 1))
                }
            }
        } else {
            let buf = self.new_text();
            self.format_into(&buf, args, span)?;
            (self.load_field(&buf, 0), self.load_field(&buf, 1))
        };
        let at = self.at(span);
        self.rt("declare void @flint_panic_text(ptr, i64, ptr)");
        self.emit_unwinding(&format!("call void @flint_panic_text(ptr {p}, i64 {l}, ptr {at})"));
        self.term("unreachable");
        Ok(("0".into(), Ty::Void))
    }

    /// `a + b` on texts: a new `String`.
    fn concat(&mut self, a: (String, Ty), b: (String, Ty)) -> (String, Ty) {
        let buf = self.new_text();
        for (v, t) in [a, b] {
            let (p, l) = self.text_parts(&v, &t).unwrap();
            self.push_bytes(&buf, &p, &l);
        }
        self.finish_text(&buf)
    }

    /// Compares two texts: -1, 0 or 1 (`i32`).
    fn text_cmp(&mut self, a: &(String, Ty), b: &(String, Ty)) -> String {
        let (p, l) = self.text_parts(&a.0, &a.1).unwrap();
        let (q, m) = self.text_parts(&b.0, &b.1).unwrap();
        self.rt("declare i32 @flint_str_cmp(ptr, i64, ptr, i64)");
        let r = self.tmp();
        self.emit(&format!("{r} = call i32 @flint_str_cmp(ptr {p}, i64 {l}, ptr {q}, i64 {m})"));
        r
    }

    /// `i32::parse(text)`, `f64::parse(text)`, `bool::parse(text)`: a `Result<T, string>`.
    fn parse_call(&mut self, tname: &str, arg: &Spanned<Expr>, span: &Span) -> R<(String, Ty)> {
        let Some(t) = Ty::prim(tname) else { return self.fail(span, "this function") };
        let (v, at) = self.expr(arg)?;
        let Some((p, l)) = self.text_parts(&v, &at) else { return self.fail(&arg.1, "this text") };
        let rt = Ty::Result(Box::new(t.clone()), Box::new(Ty::Str));
        let res = self.alloca(&rt, "parsed");
        let (code, val) = match &t {
            Ty::Int(128, signed) => {
                // (two halves, the lower one first)
                let out = self.alloca(&Ty::Array(Box::new(I64), 2), "n");
                self.rt("declare i32 @flint_parse_int128(ptr, i64, i1, ptr)");
                let c = self.tmp();
                self.emit(&format!("{c} = call i32 @flint_parse_int128(ptr {p}, i64 {l}, i1 {}, ptr {out})", signed.signed()));
                let lo = self.load(&out, &USIZE);
                let at = self.tmp();
                self.emit(&format!("{at} = getelementptr i64, ptr {out}, i64 1"));
                let hi = self.load(&at, &USIZE);
                let (lo, hi, up, x) = (self.cast(&lo, &USIZE, &t), self.cast(&hi, &USIZE, &t), self.tmp(), self.tmp());
                self.emit(&format!("{up} = shl i128 {hi}, 64"));
                self.emit(&format!("{x} = or i128 {up}, {lo}"));
                (c, x)
            }
            Ty::Int(bits, signed) => {
                let out = self.alloca(&I64, "n");
                self.rt("declare i32 @flint_parse_int(ptr, i64, i32, i1, ptr)");
                let c = self.tmp();
                self.emit(&format!("{c} = call i32 @flint_parse_int(ptr {p}, i64 {l}, i32 {bits}, i1 {}, ptr {out})", signed.signed()));
                let x = self.load(&out, &I64);
                (c, self.cast(&x, &I64, &t))
            }
            Ty::F32 | Ty::F64 if self.ctx.no_std => return self.fail(span, "reading a number with decimals in a `#![noStd]` program"),
            Ty::F32 | Ty::F64 => {
                let out = self.alloca(&Ty::F64, "x");
                self.rt("declare i32 @flint_parse_float(ptr, i64, i1, ptr)");
                let c = self.tmp();
                self.emit(&format!("{c} = call i32 @flint_parse_float(ptr {p}, i64 {l}, i1 {}, ptr {out})", t == Ty::F32));
                let x = self.load(&out, &Ty::F64);
                (c, self.cast(&x, &Ty::F64, &t))
            }
            Ty::Bool => {
                let out = self.alloca(&Ty::Bool, "b");
                self.rt("declare i32 @flint_parse_bool(ptr, i64, ptr)");
                let c = self.tmp();
                self.emit(&format!("{c} = call i32 @flint_parse_bool(ptr {p}, i64 {l}, ptr {out})"));
                (c, self.load(&out, &Ty::Bool))
            }
            _ => return self.fail(span, "this function"),
        };
        let m1 = self.str_const(&format!("the text is not a valid {tname}"));
        let m2 = self.str_const(&format!("the number does not fit into {tname}"));
        let m3 = self.str_const(&format!("a negative number does not fit into {tname}"));
        let (c1, c2, s1, s2) = (self.tmp(), self.tmp(), self.tmp(), self.tmp());
        self.emit(&format!("{c1} = icmp eq i32 {code}, 2"));
        self.emit(&format!("{s1} = select i1 {c1}, {{ ptr, i64 }} {m2}, {{ ptr, i64 }} {m3}"));
        self.emit(&format!("{c2} = icmp eq i32 {code}, 1"));
        self.emit(&format!("{s2} = select i1 {c2}, {{ ptr, i64 }} {m1}, {{ ptr, i64 }} {s1}"));
        let ok = self.tmp();
        self.emit(&format!("{ok} = icmp eq i32 {code}, 0"));
        let tl = self.ll(&rt);
        let (f0, f1, f2) = (self.tmp(), self.tmp(), self.tmp());
        self.emit(&format!("{f0} = getelementptr {tl}, ptr {res}, i32 0, i32 0"));
        self.emit(&format!("store i1 {ok}, ptr {f0}"));
        self.emit(&format!("{f1} = getelementptr {tl}, ptr {res}, i32 0, i32 1"));
        self.store(&f1, &val, &t);
        self.emit(&format!("{f2} = getelementptr {tl}, ptr {res}, i32 0, i32 2"));
        self.emit(&format!("store {{ ptr, i64 }} {s2}, ptr {f2}"));
        Ok((res, rt))
    }

    /// `x.compare(y)`, `x.equals(y)` on numbers, `bool` and texts.
    fn compare_call(&mut self, recv: &Spanned<Expr>, method: &str, arg: &Spanned<Expr>, span: &Span) -> R<(String, Ty)> {
        let a = self.expr(recv)?;
        let hint = if self.is_text(&a.1) { None } else { Some(a.1.clone()) };
        let b = self.expr_with(arg, hint)?;
        if self.is_text(&a.1) {
            let c = self.text_cmp(&a, &b);
            if method == "compare" {
                return Ok((c, I32));
            }
            let r = self.tmp();
            self.emit(&format!("{r} = icmp eq i32 {c}, 0"));
            return Ok((r, Ty::Bool));
        }
        let t = a.1.clone();
        let ll = self.ll(&t);
        let (lt, gt, eq) = match &t {
            Ty::Int(_, Sg::I | Sg::Isize) => ("icmp slt", "icmp sgt", "icmp eq"),
            Ty::Int(_, Sg::U | Sg::Usize) | Ty::Bool | Ty::Char => ("icmp ult", "icmp ugt", "icmp eq"),
            Ty::F32 | Ty::F64 => ("fcmp olt", "fcmp ogt", "fcmp oeq"),
            // Tuples, arrays, slices, enums: part by part.
            _ if method == "equals" && t == b.1 => return Ok((self.eq_value(&a.0, &b.0, &t, span)?, Ty::Bool)),
            _ => return self.fail(span, "this method"),
        };
        if method == "equals" {
            let r = self.tmp();
            self.emit(&format!("{r} = {eq} {ll} {}, {}", a.0, b.0));
            return Ok((r, Ty::Bool));
        }
        let (x, y, s1, s2) = (self.tmp(), self.tmp(), self.tmp(), self.tmp());
        self.emit(&format!("{x} = {lt} {ll} {}, {}", a.0, b.0));
        self.emit(&format!("{y} = {gt} {ll} {}, {}", a.0, b.0));
        self.emit(&format!("{s1} = select i1 {y}, i32 1, i32 0"));
        self.emit(&format!("{s2} = select i1 {x}, i32 -1, i32 {s1}"));
        Ok((s2, I32))
    }

    /// The type of `Type::f(...)` in a call: written, the struct itself, or (for a
    /// generic struct written without type arguments) the type the result goes to.
    fn path_owner(&self, ty: &str, targs: &[Spanned<TypeExpr>], name: &str, args: &[Spanned<Expr>], hint: Option<&Ty>) -> Option<Ty> {
        if !targs.is_empty() {
            return self.ty_of(&TypeExpr::Generic { name: ty.to_string(), args: targs.to_vec(), mark: Mode::Read });
        }
        if let Some(t) = self.named_ty(ty) {
            return Some(t);
        }
        if !self.ctx.gstructs.contains_key(ty) {
            return None;
        }
        if let Some(h @ Ty::Struct(n)) = hint {
            if self.ctx.template(n) == ty {
                return Some(h.clone());
            }
        }
        // From the arguments: `Set::of([Day::Sat])`, `List::of([1, 2])`.
        let g = self.ctx.gfns.get(&format!("{ty}::{name}"))?;
        let decl = self.ctx.gstructs.get(ty)?;
        let params: Vec<String> = decl.generics.iter().map(|p| p.name.0.clone()).collect();
        let mut env = Vec::new();
        for (a, p) in args.iter().zip(&g.func.params) {
            if let Some(t) = self.static_ty(a) {
                unify(self.ctx, &p.ty.0, &t, &params, &mut env);
            }
        }
        let targs: Option<Vec<Ty>> = params.iter().map(|p| env.iter().find(|(n, _)| n == p).map(|(_, t)| t.clone())).collect();
        self.ctx.instance(ty, targs?)
    }

    fn memmove(&mut self, dst: &str, src: &str, bytes: &str) {
        self.st.decls.insert("declare void @llvm.memmove.p0.p0.i64(ptr, ptr, i64, i1)".into());
        self.emit(&format!("call void @llvm.memmove.p0.p0.i64(ptr {dst}, ptr {src}, i64 {bytes}, i1 false)"));
    }

    /// `x == y` for any type (an `i1`).
    fn eq_value(&mut self, x: &str, y: &str, t: &Ty, span: &Span) -> R<String> {
        let r = self.tmp();
        match t {
            Ty::Int(..) | Ty::Bool | Ty::Char => {
                let ll = self.ll(t);
                self.emit(&format!("{r} = icmp eq {ll} {x}, {y}"));
            }
            Ty::F32 | Ty::F64 => {
                let ll = self.ll(t);
                self.emit(&format!("{r} = fcmp oeq {ll} {x}, {y}"));
            }
            Ty::Ptr(_) => self.emit(&format!("{r} = icmp eq ptr {x}, {y}")),
            Ty::Void => return Ok("true".into()),
            _ if self.is_text(t) => {
                let c = self.text_cmp(&(x.to_string(), t.clone()), &(y.to_string(), t.clone()));
                self.emit(&format!("{r} = icmp eq i32 {c}, 0"));
            }
            Ty::Struct(_) | Ty::Enum(..) if self.method_target(t, "equals").is_some() => {
                let (key, env) = self.method_target(t, "equals").unwrap();
                let Some((name, sig)) = self.resolve(&key, env) else { return self.fail(span, "`==` on these values") };
                return Ok(self.emit_call(&name, &sig, vec![format!("ptr {x}"), format!("ptr {y}")], span)?.0);
            }
            Ty::Enum(n, _) if !self.ctx.has_data(n) => {
                let (tx, tt) = self.load_tag(x, t);
                let (ty_, _) = self.load_tag(y, t);
                let ll = self.ll(&tt);
                self.emit(&format!("{r} = icmp eq {ll} {tx}, {ty_}"));
            }
            Ty::Slice(_) => {
                let (a, b) = (self.alloca(t, "lhs"), self.alloca(t, "rhs"));
                self.emit(&format!("store {{ ptr, i64 }} {x}, ptr {a}"));
                self.emit(&format!("store {{ ptr, i64 }} {y}, ptr {b}"));
                let name = self.helper("eq", t);
                self.emit_unwinding(&format!("{r} = call i1 {name}(ptr {a}, ptr {b})"));
            }
            Ty::Tuple(_) | Ty::Array(..) | Ty::Enum(..) | Ty::Result(..) => {
                let name = self.helper("eq", t);
                self.emit_unwinding(&format!("{r} = call i1 {name}(ptr {x}, ptr {y})"));
            }
            _ => return self.fail(span, "`==` on these values"),
        }
        Ok(r)
    }

    /// Jumps to `end` with the result `false` when `c` is false.
    fn eq_step(&mut self, c: &str, res: &str, end: &str) {
        let (no, go) = (self.new_label("ne"), self.new_label("eqnext"));
        self.term(&format!("br i1 {c}, label %{go}, label %{no}"));
        self.start(&no);
        self.emit(&format!("store i1 false, ptr {res}"));
        self.br(end);
        self.start(&go);
    }

    /// The body of `#eq.T`: whether the values at `a` and `b` are equal (an `i1`).
    fn eq_body(&mut self, a: &str, b: &str, t: &Ty, span: &Span) -> R<String> {
        let res = self.alloca(&Ty::Bool, "same");
        self.emit(&format!("store i1 true, ptr {res}"));
        let end = self.new_label("endeq");
        let tl = self.ll(t);
        match t {
            Ty::Tuple(items) => {
                for (i, it) in items.iter().enumerate() {
                    let (pa, pb) = (self.tmp(), self.tmp());
                    self.emit(&format!("{pa} = getelementptr {tl}, ptr {a}, i32 0, i32 {i}"));
                    self.emit(&format!("{pb} = getelementptr {tl}, ptr {b}, i32 0, i32 {i}"));
                    let (xa, xb) = (self.load(&pa, it), self.load(&pb, it));
                    let c = self.eq_value(&xa, &xb, it, span)?;
                    self.eq_step(&c, &res, &end);
                }
            }
            Ty::Array(..) | Ty::Slice(_) => {
                let (va, vb) = if let Ty::Slice(_) = t { (self.load(a, t), self.load(b, t)) } else { (a.to_string(), b.to_string()) };
                let (pa, la, el) = self.view_of(va, t.clone(), span)?;
                let (pb, lb, _) = self.view_of(vb, t.clone(), span)?;
                let c = self.tmp();
                self.emit(&format!("{c} = icmp eq i64 {la}, {lb}"));
                self.eq_step(&c, &res, &end);
                let ell = self.ll(&el);
                let mut r = Ok(());
                self.each_elem(&pa, &la, &el, |g, x| {
                    let (i1, i2, k, y) = (g.tmp(), g.tmp(), g.tmp(), g.tmp());
                    g.emit(&format!("{i1} = ptrtoint ptr {x} to i64"));
                    g.emit(&format!("{i2} = ptrtoint ptr {pa} to i64"));
                    g.emit(&format!("{k} = sub i64 {i1}, {i2}"));
                    g.emit(&format!("{y} = getelementptr i8, ptr {pb}, i64 {k}"));
                    let _ = &ell;
                    let (xa, xb) = (g.load(x, &el), g.load(&y, &el));
                    match g.eq_value(&xa, &xb, &el, span) {
                        Ok(c) => g.eq_step(&c, &res, &end),
                        Err(()) => r = Err(()),
                    }
                    Ok(())
                })?;
                r?;
            }
            Ty::Enum(..) | Ty::Result(..) => {
                let (tag_ty, vs) = self.variants_of(t).unwrap();
                let (ta, _) = self.load_tag(a, t);
                let (tb, _) = self.load_tag(b, t);
                let gl = self.ll(&tag_ty);
                let c = self.tmp();
                self.emit(&format!("{c} = icmp eq {gl} {ta}, {tb}"));
                self.eq_step(&c, &res, &end);
                for var in &vs {
                    if var.fields.iter().all(|(_, ft)| *ft == Ty::Void) {
                        continue;
                    }
                    let (yes, no) = (self.new_label("variant"), self.new_label("next"));
                    let c = self.tmp();
                    self.emit(&format!("{c} = icmp eq {gl} {ta}, {}", Self::tag_const(&tag_ty, var.tag)));
                    self.term(&format!("br i1 {c}, label %{yes}, label %{no}"));
                    self.start(&yes);
                    for (i, (_, ft)) in var.fields.iter().enumerate() {
                        let (pa, _) = self.variant_field(a, t, &var.name, i);
                        let (pb, _) = self.variant_field(b, t, &var.name, i);
                        let (xa, xb) = (self.load(&pa, ft), self.load(&pb, ft));
                        let c = self.eq_value(&xa, &xb, ft, span)?;
                        self.eq_step(&c, &res, &end);
                    }
                    self.br(&end);
                    self.start(&no);
                }
            }
            _ => return self.fail(span, "`==` on these values"),
        }
        self.br(&end);
        self.start(&end);
        Ok(self.load(&res, &Ty::Bool))
    }

    // ----- places -------------------------------------------------------

    /// An array or slice: pointer to the first element, length (i64), element type.
    fn view(&mut self, e: &Spanned<Expr>) -> R<(String, String, Ty)> {
        let (v, t) = self.expr(e)?;
        self.view_of(v, t, &e.1)
    }

    fn view_of(&mut self, v: String, t: Ty, span: &Span) -> R<(String, String, Ty)> {
        match t {
            Ty::Array(el, n) => Ok((v, n.to_string(), *el)),
            Ty::Struct(_) if self.method_target(&t, "slice").is_some() => {
                // `impl Sliceable`: indexed through its `slice()`.
                let (key, env) = self.method_target(&t, "slice").unwrap();
                let Some((name, sig)) = self.resolve(&key, env) else { return self.fail(span, "indexing this value") };
                let (s, st) = self.emit_call(&name, &sig, vec![format!("ptr {v}")], span)?;
                self.view_of(s, st, span)
            }
            Ty::Struct(_) if self.derefs_to_view(&t) => {
                // A wrapper with `Deref`: the elements of the value inside.
                let (a, inner) = self.deref_step(v, t, true, span)?;
                self.view_of(a, inner, span)
            }
            Ty::Slice(el) => {
                let (p, l) = (self.tmp(), self.tmp());
                self.emit(&format!("{p} = extractvalue {{ ptr, i64 }} {v}, 0"));
                self.emit(&format!("{l} = extractvalue {{ ptr, i64 }} {v}, 1"));
                Ok((p, l, *el))
            }
            _ => self.fail(span, "indexing this value"),
        }
    }

    /// The body of a text intrinsic of std::core (`textLen`, `textByte`, `textSlice`):
    /// byte lengths and indexes of UTF-8 text, checked at run time.
    /// `ptr::read(p)` / `ptr::write(p, v)` of std::ptr: a bitwise copy of the
    /// value, without moving or dropping anything (Rust's `ptr::read` / `ptr::write`).
    /// The `Writer` functions of `std::fmt` (a `Writer` is a text being built, `{ ptr, i64, i64 }`).
    fn fmt_intrinsic(&mut self, name: &str, span: &Span) -> R<()> {
        let var = |n: &str| (Expr::Var(n.to_string()), span.clone());
        match name {
            "writerNew" => {
                self.emit("store { ptr, i64, i64 } zeroinitializer, ptr %ret");
                self.term("ret void");
            }
            "writerTo" => {
                // `#![noStd]`: `data` and `send` stand in the places of the text and its
                // capacity; the runtime calls `send` for every piece.
                self.emit("store { ptr, i64, i64 } zeroinitializer, ptr %ret");
                if self.ctx.no_std {
                    let (f, c) = (self.tmp(), self.heap_field("%ret", 2));
                    self.emit("store ptr %a.data, ptr %ret");
                    self.emit(&format!("{f} = ptrtoint ptr %a.send to i64"));
                    self.emit(&format!("store i64 {f}, ptr {c}"));
                }
                self.term("ret void");
            }
            "writerKeeps" => self.term(&format!("ret i1 {}", !self.ctx.no_std)),
            "writerText" => {
                let (v, t) = self.expr(&var("out"))?;
                let (p, l) = self.text_parts(&v, &t).ok_or(())?;
                let (a, b) = (self.tmp(), self.tmp());
                self.emit(&format!("{a} = insertvalue {{ ptr, i64 }} undef, ptr {p}, 0"));
                self.emit(&format!("{b} = insertvalue {{ ptr, i64 }} {a}, i64 {l}, 1"));
                self.term(&format!("ret {{ ptr, i64 }} {b}"));
            }
            "writerOut" => {
                // The buffer of the standard output of this thread, kept from line to line.
                self.rt("declare void @flint_out_take(ptr)");
                self.emit("call void @flint_out_take(ptr %ret)");
                self.term("ret void");
            }
            "writerPrint" => {
                let (w, _) = self.addr_of(&var("w"))?;
                self.rt("declare void @flint_out_print(ptr, i1)");
                self.emit(&format!("call void @flint_out_print(ptr {w}, i1 %a.newline)"));
                self.term("ret void");
            }
            "writerPrintErr" => {
                let (w, _) = self.addr_of(&var("w"))?;
                self.rt("declare void @flint_err_print(ptr, i1)");
                self.emit(&format!("call void @flint_err_print(ptr {w}, i1 %a.newline)"));
                self.term("ret void");
            }
            "writerLen" => {
                let (o, _) = self.addr_of(&var("out"))?;
                let l = self.load_field(&o, 1);
                self.term(&format!("ret i64 {l}"));
            }
            "writerAlign" => {
                let (o, _) = self.addr_of(&var("out"))?;
                self.rt("declare void @flint_str_align(ptr, i64, i64)");
                self.emit(&format!("call void @flint_str_align(ptr {o}, i64 %a.start, i64 %a.width)"));
                self.term("ret void");
            }
            "writeValue" => {
                let (o, _) = self.addr_of(&var("out"))?;
                let (mut v, mut t) = self.expr(&var("value"))?;
                // A borrow `&T` is written as its value.
                while let Ty::Ptr(inner) = t {
                    v = self.behind(&v, &inner);
                    t = *inner;
                }
                let plain = self.new_label("plain");
                let spec = self.new_label("spec");
                let c = self.tmp();
                self.emit(&format!("{c} = icmp eq i8 %a.letter, 0"));
                self.term(&format!("br i1 {c}, label %{plain}, label %{spec}"));
                self.start(&plain);
                self.write_value(&o, &v, &t, span)?;
                self.term("ret void");
                self.start(&spec);
                let letter = self.tmp();
                self.emit(&format!("{letter} = zext i8 %a.letter to i32"));
                match &t {
                    Ty::Int(bits, signed) => {
                        let (hi, lo) = self.halves(&v, &t);
                        self.rt("declare void @flint_str_fmt_int(ptr, i64, i64, i32, i32, i32, i32)");
                        self.emit(&format!("call void @flint_str_fmt_int(ptr {o}, i64 {hi}, i64 {lo}, i32 {}, i32 {bits}, i32 {letter}, i32 %a.digits)", signed.signed() as i32));
                    }
                    Ty::F32 | Ty::F64 => {
                        // `D` and `X` are for whole numbers only.
                        let up = self.tmp();
                        self.emit(&format!("{up} = and i32 {letter}, 223"));
                        let (d, x) = (self.tmp(), self.tmp());
                        self.emit(&format!("{d} = icmp eq i32 {up}, 68"));
                        self.emit(&format!("{x} = icmp eq i32 {up}, 88"));
                        let bad = self.tmp();
                        self.emit(&format!("{bad} = or i1 {d}, {x}"));
                        let (no, yes) = (self.new_label("fmtbad"), self.new_label("fmtok"));
                        self.term(&format!("br i1 {bad}, label %{no}, label %{yes}"));
                        self.start(&no);
                        let msg = format!("format `D`/`X` works only on whole numbers, but the value is `{}`", mangle(&t));
                        let m = self.st.string(&msg);
                        let at = self.at(span);
                        self.rt("declare void @flint_panic_text(ptr, i64, ptr)");
                        self.emit_unwinding(&format!("call void @flint_panic_text(ptr {m}, i64 {}, ptr {at})", msg.len()));
                        self.term("unreachable");
                        self.start(&yes);
                        let x = self.cast(&v, &t, &Ty::F64);
                        self.rt("declare void @flint_str_fmt_float(ptr, double, i32, i32)");
                        self.emit(&format!("call void @flint_str_fmt_float(ptr {o}, double {x}, i32 {letter}, i32 %a.digits)"));
                    }
                    _ => {
                        let msg = format!("formats like `F2` work only on numbers, but the value is `{}`", mangle(&t));
                        let m = self.st.string(&msg);
                        let at = self.at(span);
                        self.rt("declare void @flint_panic_text(ptr, i64, ptr)");
                        self.emit_unwinding(&format!("call void @flint_panic_text(ptr {m}, i64 {}, ptr {at})", msg.len()));
                        self.term("unreachable");
                        return Ok(());
                    }
                }
                self.term("ret void");
            }
            _ => return self.fail(span, "this function"),
        }
        Ok(())
    }

    /// `alloc<T>`, `realloc<T>`, `dealloc<T>` of std::alloc: the runtime gets the
    /// size and the alignment of `T`.
    fn alloc_intrinsic(&mut self, name: &str, sig: &Sig) {
        let of = if name == "alloc" { Some(&sig.ret) } else { sig.params.first().map(|p| &p.1) };
        let Some(Ty::Ptr(el)) = of else { return };
        let (size, align) = (self.size_of(el), self.align_of(el));
        match name {
            "dealloc" => {
                self.rt("declare void @flint_heap_dealloc(ptr, i64)");
                self.emit(&format!("call void @flint_heap_dealloc(ptr %a.p, i64 {align})"));
            }
            "alloc" => {
                self.rt("declare noalias ptr @flint_heap_alloc(i64, i64, i64)");
                let r = self.tmp();
                self.emit(&format!("{r} = call ptr @flint_heap_alloc(i64 %a.count, i64 {size}, i64 {align})"));
                self.term(&format!("ret ptr {r}"));
            }
            _ => {
                self.rt("declare ptr @flint_heap_realloc(ptr, i64, i64, i64, i64)");
                let r = self.tmp();
                self.emit(&format!("{r} = call ptr @flint_heap_realloc(ptr %a.p, i64 %a.oldCount, i64 %a.newCount, i64 {size}, i64 {align})"));
                self.term(&format!("ret ptr {r}"));
            }
        }
    }

    /// `addWithOverflow`, `subWithOverflow`, `mulWithOverflow` of std::core: the low
    /// bits of the result and whether it did not fit.
    fn overflow_intrinsic(&mut self, name: &str, sig: &Sig, span: &Span) -> R<()> {
        let t = sig.params.first().map(|p| p.1.clone()).unwrap_or(Ty::Void);
        let Ty::Int(_, signed) = t else {
            let what = match &t { Ty::Struct(n) => n.clone(), other => mangle(other) };
            let mut d = Diag::new(span.clone(), format!("`{name}` works only on built-in integers, not on `{what}`"));
            d.label("the operation has no processor instruction for this type");
            self.errs.push(d);
            return Err(());
        };
        let ll = self.ll(&t);
        let f = format!("@llvm.{}{}.with.overflow.{ll}", if signed.signed() { "s" } else { "u" }, &name[..3]);
        self.st.decls.insert(format!("declare {{{ll}, i1}} {f}({ll}, {ll})"));
        let (pair, v, o, p) = (self.tmp(), self.tmp(), self.tmp(), self.tmp());
        self.emit(&format!("{pair} = call {{{ll}, i1}} {f}({ll} %a.a, {ll} %a.b)"));
        self.emit(&format!("{v} = extractvalue {{{ll}, i1}} {pair}, 0"));
        self.emit(&format!("{o} = extractvalue {{{ll}, i1}} {pair}, 1"));
        let rl = self.ll(&sig.ret);
        self.emit(&format!("{p} = getelementptr {rl}, ptr %ret, i32 0, i32 1"));
        self.store("%ret", &v, &t);
        self.store(&p, &o, &Ty::Bool);
        self.term("ret void");
        Ok(())
    }

    fn ptr_intrinsic(&mut self, name: &str, sig: &Sig) {
        if name == "read" {
            let t = sig.ret.clone();
            if sig.how == Ret::Sret {
                self.copy_mem("%ret", "%a.p", &t);
                self.emit("ret void");
                self.terminated = true;
            } else if t != Ty::Void {
                let v = self.load("%a.p", &t);
                let ll = self.ll(&t);
                self.emit(&format!("ret {ll} {v}"));
                self.terminated = true;
            }
            return;
        }
        if name == "copy" {
            // `count` values; the two places may overlap.
            if let Some((_, Ty::Ptr(el))) = sig.params.first() {
                let size = self.size_of(el);
                let bytes = self.tmp();
                self.emit(&format!("{bytes} = mul i64 %a.count, {size}"));
                self.memmove("%a.to", "%a.from", &bytes);
            }
            return;
        }
        if name == "dropInPlace" {
            if let Some((_, Ty::Ptr(el))) = sig.params.first() {
                if self.ctx.needs_drop(el) {
                    let _ = self.each_elem("%a.p", "%a.count", el, |g, a| {
                        g.drop_at(a, el);
                        Ok(())
                    });
                }
            }
            return;
        }
        let t = sig.params.last().map(|p| p.1.clone()).unwrap_or(Ty::Void);
        if t.is_mem() {
            self.copy_mem("%a.p", "%a.value", &t);
            // The value now lives at `p`: it is not cleaned up here.
            if let Some(f) = self.var("value").and_then(|v| v.flag) {
                self.emit(&format!("store i1 false, ptr {f}"));
            }
        } else if t != Ty::Void {
            let ll = self.ll(&t);
            self.emit(&format!("store {ll} %a.value, ptr %a.p"));
        }
    }

    fn text_intrinsic(&mut self, name: &str, span: &Span) {
        if name == "textFromBytes" || name == "textBytes" {
            // A `u8[]` and a `string` are both `{ ptr, i64 }`.
            self.emit(if name == "textBytes" { "ret { ptr, i64 } %a.text" } else { "ret { ptr, i64 } %a.bytes" });
            self.terminated = true;
            return;
        }
        let (p, len) = (self.tmp(), self.tmp());
        self.emit(&format!("{p} = extractvalue {{ ptr, i64 }} %a.text, 0"));
        self.emit(&format!("{len} = extractvalue {{ ptr, i64 }} %a.text, 1"));
        let s = self.at(span);
        match name {
            "textLen" => {
                self.emit(&format!("ret i64 {len}"));
            }
            "textByte" => {
                let (bad, a, b) = (self.tmp(), self.tmp(), self.tmp());
                let i = "%a.i";
                self.emit(&format!("{bad} = icmp uge i64 {i}, {len}"));
                self.st.decls.insert("declare void @flint_panic_index(i64, i64, ptr)".into());
                self.panic_call_if(&bad, &format!("call void @flint_panic_index(i64 {i}, i64 {len}, ptr {s})"));
                self.emit(&format!("{a} = getelementptr i8, ptr {p}, i64 {i}"));
                self.emit(&format!("{b} = load i8, ptr {a}"));
                self.emit(&format!("ret i8 {b}"));
            }
            _ => {
                let (q, n, r1, r2) = (self.tmp(), self.tmp(), self.tmp(), self.tmp());
                let (a, b) = ("%a.start", "%a.end");
                self.st.decls.insert("declare ptr @flint_text_slice(ptr, i64, i64, i64, ptr)".into());
                self.emit_unwinding(&format!("{q} = call ptr @flint_text_slice(ptr {p}, i64 {len}, i64 {a}, i64 {b}, ptr {s})"));
                self.emit(&format!("{n} = sub i64 {b}, {a}"));
                self.emit(&format!("{r1} = insertvalue {{ ptr, i64 }} undef, ptr {q}, 0"));
                self.emit(&format!("{r2} = insertvalue {{ ptr, i64 }} {r1}, i64 {n}, 1"));
                self.emit(&format!("ret {{ ptr, i64 }} {r2}"));
            }
        }
        self.terminated = true;
    }

    /// An integer as i64 (for indexes).
    fn to_i64(&mut self, v: &str, t: &Ty) -> String {
        self.cast(v, t, &I64)
    }

    /// The address of element `index` of the array/slice `base`, checked against its length.
    fn elem_addr(&mut self, (p, len, el): (String, String, Ty), index: &Spanned<Expr>) -> R<(String, Ty)> {
        let last = self.tmp();
        self.emit(&format!("{last} = sub i64 {len}, 1"));
        self.dollars.push(last);
        let r = self.expr(index);
        self.dollars.pop();
        let (iv, it) = r?;
        let i = self.to_i64(&iv, &it);
        if !self.info.proven_indexes.contains(&(index.1.start, index.1.end)) {
            let bad = self.tmp();
            // Negative indexes are huge when compared without sign.
            self.emit(&format!("{bad} = icmp uge i64 {i}, {len}"));
            let s = self.at(&index.1);
            self.st.decls.insert("declare void @flint_panic_index(i64, i64, ptr)".into());
            self.panic_call_if(&bad, &format!("call void @flint_panic_index(i64 {i}, i64 {len}, ptr {s})"));
        }
        let a = self.tmp();
        let ell = self.ll(&el);
        self.emit(&format!("{a} = getelementptr {ell}, ptr {p}, i64 {i}"));
        Ok((a, el))
    }

    /// The address of field `name` of the struct or tuple at `base`.
    fn field_addr(&mut self, base: &str, t: &Ty, name: &Spanned<String>) -> R<(String, Ty)> {
        let (a, ft, kept) = self.field_gep(base, t, name)?;
        // A field that keeps a borrow (`&'a Player p;`): the borrowed value.
        if let (true, Ty::Ptr(inner)) = (kept, &ft) {
            if let Ty::Slice(_) = **inner {
                // (a slice is kept in the field itself)
                return Ok((a, (**inner).clone()));
            }
            let p = self.tmp();
            self.emit(&format!("{p} = load ptr, ptr {a}"));
            return Ok((p, (**inner).clone()));
        }
        Ok((a, ft))
    }

    /// The address of the field itself (for a field that keeps a borrow: where the address is kept).
    fn field_slot(&mut self, base: &str, t: &Ty, name: &Spanned<String>) -> R<(String, Ty)> {
        let (a, ft, _) = self.field_gep(base, t, name)?;
        Ok((a, ft))
    }

    fn field_gep(&mut self, base: &str, t: &Ty, name: &Spanned<String>) -> R<(String, Ty, bool)> {
        let (base, t) = self.open_derefs(base.to_string(), t.clone(), &name.1)?;
        let (base, t) = (base.as_str(), &t);
        let mut kept = false;
        let (i, ft) = match t {
            Ty::Struct(s) => {
                let fs = self.ctx.sfields(s);
                kept = self.ctx.is_borrow_field(s, &name.0);
                match fs.iter().position(|(n, _)| *n == name.0) {
                    Some(i) => (i, fs[i].1.clone()),
                    None => return self.fail(&name.1, "this field"),
                }
            }
            Ty::Tuple(items) => match name.0.parse::<usize>().ok().filter(|i| *i < items.len()) {
                Some(i) => (i, items[i].clone()),
                None => return self.fail(&name.1, "this field"),
            },
            _ => return self.fail(&name.1, "this field"),
        };
        if matches!(t, Ty::Struct(n) if self.ctx.is_union(n)) {
            // Every field of a union lies at its start.
            return Ok((base.to_string(), ft, kept));
        }
        let a = self.tmp();
        let tl = self.ll(t);
        self.emit(&format!("{a} = getelementptr {tl}, ptr {base}, i32 0, i32 {i}"));
        Ok((a, ft, kept))
    }

    /// The address of a place (`x`, `p.x`, `a[i].y`) and its type.
    /// `asm("...", in(reg) x, out(reg) y, const N)` as LLVM inline assembler.
    /// LLVM numbers the outputs first, then the inputs; `{i}` becomes `$n`.
    fn inline_asm(&mut self, template: &Spanned<String>, operands: &[AsmOperand]) -> R<()> {
        let reg = |o: &AsmOperand| o.reg.as_ref().map(|r| format!("{{{r}}}")).unwrap_or_else(|| "r".into());
        let mut index: Vec<Option<usize>> = vec![None; operands.len()];
        let mut consts: Vec<Option<i128>> = vec![None; operands.len()];
        let mut constraints: Vec<String> = Vec::new();
        let mut outs: Vec<(usize, Ty)> = Vec::new();
        for (i, o) in operands.iter().enumerate() {
            let c = match o.dir {
                AsmDir::Out => format!("=&{}", reg(o)),
                AsmDir::LateOut | AsmDir::InOut => format!("={}", reg(o)),
                _ => continue,
            };
            let Some(t) = self.static_ty(&o.value) else { return self.fail(&o.value.1, "this `asm` result") };
            index[i] = Some(constraints.len());
            constraints.push(c);
            outs.push((i, t));
        }
        let mut args: Vec<String> = Vec::new();
        for (i, o) in operands.iter().enumerate() {
            match o.dir {
                AsmDir::Const => match const_int(&o.value.0, &self.ctx.consts) {
                    Some(v) => consts[i] = Some(v),
                    None => return self.fail(&o.value.1, "this `const` value of `asm` (write a number or a `const`)"),
                },
                AsmDir::In | AsmDir::InOut => {
                    let (v, t) = self.expr(&o.value)?;
                    let ll = self.ll(&t);
                    if o.dir == AsmDir::In {
                        index[i] = Some(constraints.len());
                        constraints.push(reg(o));
                    } else {
                        constraints.push(index[i].unwrap().to_string());
                    }
                    args.push(format!("{ll} {v}"));
                }
                _ => {}
            }
        }
        constraints.push("~{memory}".into());
        // The text: `{i}` -> `$n` (or the number of a `const`), `{{` -> `{`, `$` -> `$$`.
        let mut text = String::new();
        let mut next = 0usize;
        let mut chars = template.0.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '{' if chars.peek() == Some(&'{') => {
                    chars.next();
                    text.push('{');
                }
                '}' if chars.peek() == Some(&'}') => {
                    chars.next();
                    text.push('}');
                }
                '{' => {
                    let inner: String = chars.by_ref().take_while(|c| *c != '}').collect();
                    let i = if inner.is_empty() {
                        next += 1;
                        next - 1
                    } else {
                        inner.parse().unwrap_or(0)
                    };
                    match (consts.get(i).copied().flatten(), index.get(i).copied().flatten()) {
                        (Some(v), _) => text.push_str(&v.to_string()),
                        (_, Some(n)) => text.push_str(&format!("${{{n}}}")),
                        _ => {}
                    }
                }
                '$' => text.push_str("$$"),
                c => text.push(c),
            }
        }
        let esc = |t: &str| -> String {
            let mut out = String::new();
            for b in t.bytes() {
                if b == b'"' || b == b'\\' || !(0x20..0x7f).contains(&b) {
                    out.push_str(&format!("\\{b:02X}"));
                } else {
                    out.push(b as char);
                }
            }
            out
        };
        let ret = match outs.len() {
            0 => "void".to_string(),
            1 => self.ll(&outs[0].1),
            _ => format!("{{ {} }}", outs.iter().map(|(_, t)| self.ll(t)).collect::<Vec<_>>().join(", ")),
        };
        let call = format!("call {ret} asm sideeffect \"{}\", \"{}\"({})", esc(&text), constraints.join(","), args.join(", "));
        if outs.is_empty() {
            self.emit(&call);
            return Ok(());
        }
        let r = self.tmp();
        self.emit(&format!("{r} = {call}"));
        for (k, (i, t)) in outs.iter().enumerate() {
            let v = if outs.len() == 1 {
                r.clone()
            } else {
                let x = self.tmp();
                self.emit(&format!("{x} = extractvalue {ret} {r}, {k}"));
                x
            };
            let (addr, _) = self.place_addr(operands[*i].place.as_ref().unwrap())?;
            self.store(&addr, &v, t);
        }
        Ok(())
    }

    fn place_addr(&mut self, place: &Place) -> R<(String, Ty)> {
        let Some(var) = self.var(&place.root.0) else { return self.fail(&place.root.1, "this variable") };
        let mut addr = self.var_addr(&var);
        let mut t = var.t.clone();
        for seg in &place.path {
            (addr, t) = match seg {
                Seg::Field(f) => self.field_addr(&addr, &t, f)?,
                Seg::Index(i, _) if self.info.index_calls.contains_key(&(i.1.start, i.1.end)) => self.call_indexer(addr.clone(), t.clone(), i)?,
                Seg::Index(i, span) => {
                    let v = if t.is_mem() { addr.clone() } else { self.load(&addr, &t) };
                    let view = self.view_of(v, t.clone(), span)?;
                    self.elem_addr(view, i)?
                }
            };
        }
        Ok((addr, t))
    }

    /// `x[key]` with `impl Index<K>` / `IndexMut<K>` (`this` at `addr`): calls the
    /// recorded `index` / `indexMut`; the address of the element it gives.
    fn call_indexer(&mut self, addr: String, t: Ty, index: &Spanned<Expr>) -> R<(String, Ty)> {
        let m = self.info.index_calls[&(index.1.start, index.1.end)].clone();
        let (mut addr, mut t) = (addr, t);
        if let Some(steps) = self.info.index_derefs.get(&(index.1.start, index.1.end)).cloned() {
            // `g["a"]`: the indexer of the value inside the wrapper.
            for d in steps {
                (addr, t) = self.deref_step(addr, t, d, &index.1)?;
            }
        }
        let Some((k, env)) = self.method_target(&t, &m) else { return self.fail(&index.1, "this indexer") };
        // `impl<K, V, Q> Index<Q>`: `Q` from the key.
        let (k, env) = self.method_args_env(k, env, std::slice::from_ref(index), None);
        let Some((fname, sig)) = self.resolve(&k, env) else { return self.fail(&index.1, "this indexer") };
        let Some((km, kt)) = sig.params.get(1).cloned() else { return self.fail(&index.1, "this indexer") };
        let key = self.arg(index, km, &kt)?;
        // A built-in type (`string`) is passed as its value, not its address.
        let this = if t.is_mem() { format!("ptr {addr}") } else { format!("{} {}", self.ll(&t), self.load(&addr, &t)) };
        self.want_addr = true;
        let r = self.emit_call(&fname, &sig, vec![this, key], &index.1);
        self.want_addr = false;
        let (v, vt) = r?;
        if vt.is_mem() || sig.how == Ret::Borrow {
            return Ok((v, vt));
        }
        // A copy (a number): kept in a temporary.
        let a = self.alloca(&vt, "idx");
        self.store(&a, &v, &vt);
        Ok((a, vt))
    }

    /// The value (of type `t`) behind the borrow `v`; a `&T[]` is the slice itself.
    fn behind(&mut self, v: &str, t: &Ty) -> String {
        if let Ty::Slice(_) = t { v.to_string() } else { self.load(v, t) }
    }

    /// The address of the value of `e`; values not in memory are put into a temporary.
    fn addr_of(&mut self, e: &Spanned<Expr>) -> R<(String, Ty)> {
        match &e.0 {
            Expr::Var(name) if self.var(name).is_some() => {
                let var = self.var(name).unwrap();
                let a = self.var_addr(&var);
                self.moved(&var, &e.1);
                Ok((a, var.t))
            }
            Expr::Field { base, field } if !self.info.builtins.contains(&(e.1.start, e.1.end)) => {
                let (b, t) = self.addr_of(base)?;
                let r = self.field_addr(&b, &t, field)?;
                // `own p.name`, `return p.name`: the field is given away.
                self.part_moved(e);
                Ok(r)
            }
            Expr::Index { base, index } if self.info.index_calls.contains_key(&(index.1.start, index.1.end)) => {
                let (b, t) = self.addr_of(base)?;
                self.call_indexer(b, t, index)
            }
            Expr::Index { base, index } => {
                let view = self.view(base)?;
                self.elem_addr(view, index)
            }
            Expr::Own(inner) => self.addr_of(inner),
            Expr::MutRef(place) => self.place_addr(place),
            Expr::Match { value, arms } => self.match_value(value, arms, None, &e.1),
            Expr::Deref(inner) if self.deref_steps(&e.1).is_some() => {
                // `*b` on a wrapper with `Deref`: the value inside.
                let (a, t) = self.addr_of(inner)?;
                self.open_derefs(a, t, &e.1)
            }
            Expr::Deref(inner) => {
                // `*p`: the place the pointer points to.
                let (p, t) = self.expr(inner)?;
                match t {
                    Ty::Ptr(el) if matches!(*el, Ty::Slice(_)) => {
                        let a = self.alloca(&el, "slice");
                        self.store(&a, &p, &el);
                        Ok((a, *el))
                    }
                    Ty::Ptr(el) => Ok((p, *el)),
                    _ => self.fail(&e.1, "`*` on this value"),
                }
            }
            _ => {
                let (v, t) = self.expr(e)?;
                if t.is_mem() {
                    return Ok((v, t));
                }
                let a = self.alloca(&t, "tmp");
                self.store(&a, &v, &t);
                Ok((a, t))
            }
        }
    }

    // ----- expressions --------------------------------------------------

    /// An expression whose type the context knows (`Option<i32> x = None;`).
    fn expr_with(&mut self, e: &Spanned<Expr>, hint: Option<Ty>) -> R<(String, Ty)> {
        self.hint = hint;
        self.expr(e)
    }

    fn expr(&mut self, e: &Spanned<Expr>) -> R<(String, Ty)> {
        let hint = self.hint.take();
        let span = &e.1;
        if let Expr::Field { base, field } = &e.0 {
            if let (Expr::Var(n), Some((p, _, count))) = (&base.0, &self.pack) {
                if p == n && field.0 == "len" {
                    return Ok((count.to_string(), USIZE));
                }
            }
        }
        match &e.0 {
            Expr::Int(text) => {
                let Some(t) = self.lit_ty(span) else { return self.fail(span, "a number of this type") };
                let v = parse_int_literal(text).unwrap_or(0);
                Ok(match t {
                    Ty::Int(bits, _) => (Self::int_const(v, bits), t),
                    Ty::F32 | Ty::F64 => (Self::float_const(v as f64, &t), t),
                    _ => return self.fail(span, "this literal"),
                })
            }
            Expr::Float(text) => {
                let t = self.lit_ty(span).unwrap_or(Ty::F64);
                Ok((Self::float_const(parse_float_literal(text), &t), t))
            }
            Expr::Bool(b) => Ok((if *b { "true" } else { "false" }.into(), Ty::Bool)),
            Expr::Char(c) => Ok(((*c as u32).to_string(), Ty::Char)),
            Expr::Var(name) => {
                if let Some((n, t)) = self.info.const_uses.get(&(span.start, span.end)) {
                    // A number parameter `N` of generic code.
                    let (Some(v), Some(t)) = (self.num_param(n), Ty::from_type(*t)) else { return self.fail(span, "this number parameter") };
                    return Ok((match t {
                        Ty::Int(bits, _) => Self::int_const(v as u128, bits),
                        _ => v.to_string(),
                    }, t));
                }
                let Some(var) = self.var(name) else {
                    // A function as a value.
                    let Some(sig) = self.ctx.fns.get(name).cloned() else { return self.fail(span, "this name as a value") };
                    return Ok((self.fn_value(name, &sig), Self::fn_ty(&sig)));
                };
                let a = self.var_addr(&var);
                self.moved(&var, span);
                Ok((self.load(&a, &var.t), var.t))
            }
            Expr::Field { base, field } if self.info.builtins.contains(&(span.start, span.end)) => {
                // `a.len`
                let (_, len, _) = if self.deref_steps(&field.1).is_some() {
                    // `b.len` on a wrapper of an array.
                    let (a, t) = self.addr_of(base)?;
                    let (a, t) = self.open_derefs(a, t, &field.1)?;
                    let v = if t.is_mem() { a } else { self.load(&a, &t) };
                    self.view_of(v, t, &field.1)?
                } else {
                    self.view(base)?
                };
                Ok((len, USIZE))
            }
            Expr::Field { .. } | Expr::Index { .. } => {
                let (a, t) = self.addr_of(e)?;
                Ok((self.load(&a, &t), t))
            }
            Expr::Own(inner) | Expr::MutOf(inner) => self.expr_with(inner, hint),
            Expr::MutRef(place) => {
                let (a, t) = self.place_addr(place)?;
                Ok((self.load(&a, &t), t))
            }
            Expr::Dollar => {
                let Some(last) = self.dollars.last().cloned() else { return self.fail(span, "`$` here") };
                let t = self.lit_ty(span).unwrap_or(USIZE);
                Ok((self.cast(&last, &I64, &t), t))
            }
            Expr::Unary(UnOp::Not, inner) => {
                let (v, t) = self.expr_with(inner, hint)?;
                let r = self.tmp();
                let ll = self.ll(&t);
                // `-1` is all ones, also `true` for i1.
                self.emit(&format!("{r} = xor {ll} {v}, -1"));
                Ok((r, t))
            }
            Expr::Unary(UnOp::Tilde, _) => self.fail(span, "`~`"),
            Expr::Unary(UnOp::Neg, inner) => {
                if let Expr::Int(text) = &inner.0 {
                    // `-128` must work for i8 even though `128` alone does not fit.
                    if let Some(t @ Ty::Int(bits, _)) = self.lit_ty(&inner.1) {
                        let v = parse_int_literal(text).unwrap_or(0).wrapping_neg();
                        return Ok((Self::int_const(v, bits), t));
                    }
                }
                let (v, t) = self.expr(inner)?;
                if t.is_float() {
                    let r = self.tmp();
                    let ll = self.ll(&t);
                    self.emit(&format!("{r} = fneg {ll} {v}"));
                    return Ok((r, t));
                }
                let r = self.checked(BinOp::Sub, "0", &v, &t, span);
                Ok((r, t))
            }
            Expr::Cast { ty, inner } => {
                let (v, from) = self.expr(inner)?;
                if let Some(e) = self.ctx.enums.get(&ty.0).filter(|e| e.0.generics.is_empty()).map(|_| Ty::Enum(ty.0.clone(), Vec::new())) {
                    // `(Status)n`
                    if !matches!(from, Ty::Int(..)) {
                        return self.fail(span, "this cast");
                    }
                    return Ok((self.int_to_enum(&v, &from, &e), e));
                }
                let Some(to) = Ty::prim(&ty.0) else { return self.fail(&ty.1, "a cast to this type") };
                if let Ty::Enum(..) = from {
                    // `(u8)status`: the number of the variant.
                    let (tag, tt) = self.load_tag(&v, &from);
                    return Ok((self.cast(&tag, &tt, &to), to));
                }
                Ok((self.cast(&v, &from, &to), to))
            }
            Expr::Binary(a, op, b) => self.binary(a, *op, b, span),
            Expr::Match { value, arms } => {
                let (a, t) = self.match_value(value, arms, hint, span)?;
                Ok((self.load(&a, &t), t))
            }
            Expr::Ternary(c, a, b) => {
                if self.static_ty(a).is_some_and(|t| self.ctx.needs_drop(&t)) {
                    return self.fail(span, "`? :` with values that own heap memory");
                }
                let c = self.cond(c)?;
                let (yes, no, end) = (self.new_label("tyes"), self.new_label("tno"), self.new_label("tend"));
                self.term(&format!("br i1 {c}, label %{yes}, label %{no}"));
                self.start(&yes);
                let (va, t) = self.expr_with(a, hint.clone())?;
                let from_a = self.cur.clone();
                self.br(&end);
                self.start(&no);
                let (vb, _) = self.expr_with(b, hint)?;
                let from_b = self.cur.clone();
                self.br(&end);
                self.start(&end);
                let r = self.tmp();
                let ll = self.ctx.val_ll(&t);
                self.emit(&format!("{r} = phi {ll} [ {va}, %{from_a} ], [ {vb}, %{from_b} ]"));
                Ok((r, t))
            }
            Expr::IncDec { place, increment, prefix } => {
                let (slot, t) = self.place_addr(place)?;
                let old = self.load(&slot, &t);
                let new = self.step(&old, &t, *increment, span);
                self.store(&slot, &new, &t);
                Ok((if *prefix { new } else { old }, t))
            }
            Expr::Tuple(items) => {
                let mut vals = Vec::new();
                for (i, it) in items.iter().enumerate() {
                    let h = match &hint {
                        Some(Ty::Tuple(ts)) => ts.get(i).cloned(),
                        _ => None,
                    };
                    let v = self.expr_with(it, h)?;
                    self.hold(it, &v);
                    vals.push(v);
                }
                let t = Ty::Tuple(vals.iter().map(|(_, t)| t.clone()).collect());
                let a = self.alloca(&t, "tuple");
                let tl = self.ll(&t);
                for (i, (v, vt)) in vals.iter().enumerate() {
                    let f = self.tmp();
                    self.emit(&format!("{f} = getelementptr {tl}, ptr {a}, i32 0, i32 {i}"));
                    self.store(&f, v, vt);
                }
                self.temp(&a, &t);
                Ok((a, t))
            }
            Expr::Array(items) => {
                let mut vals = Vec::new();
                let h = match &hint {
                    Some(Ty::Array(el, _)) => Some((**el).clone()),
                    _ => None,
                };
                for it in items {
                    let v = self.expr_with(it, h.clone())?;
                    self.hold(it, &v);
                    vals.push(v);
                }
                let Some(el) = vals.first().map(|(_, t)| t.clone()).or(h) else { return self.fail(span, "an empty array") };
                let t = Ty::Array(Box::new(el.clone()), vals.len() as u64);
                let a = self.alloca(&t, "array");
                let ell = self.ll(&el);
                for (i, (v, _)) in vals.iter().enumerate() {
                    let f = self.tmp();
                    self.emit(&format!("{f} = getelementptr {ell}, ptr {a}, i64 {i}"));
                    self.store(&f, v, &el);
                }
                self.temp(&a, &t);
                Ok((a, t))
            }
            Expr::ArrayRepeat { value, counts } => {
                let mut ns = Vec::new();
                for c in counts {
                    let n = self.info.counts.get(&(c.1.start, c.1.end)).map(|n| *n as i128).or_else(|| {
                        let p = self.info.param_counts.get(&(c.1.start, c.1.end))?;
                        self.num_param(p)
                    });
                    match n {
                        Some(n) => ns.push(n as u64),
                        None => return self.fail(&c.1, "this count"),
                    }
                }
                // (the type of the value: one level of the array less for each count)
                let h = ns.iter().fold(hint, |h, _| match h {
                    Some(Ty::Array(el, _)) => Some(*el),
                    _ => None,
                });
                let (v, el) = self.expr_with(value, h)?;
                let t = ns.iter().rev().fold(el.clone(), |t, n| Ty::Array(Box::new(t), *n));
                let total: u64 = ns.iter().product();
                let a = self.alloca(&t, "array");
                // Nested arrays lie one after another: fill them as one long row.
                let counter = self.alloca(&I64, "k");
                self.emit(&format!("store i64 0, ptr {counter}"));
                let (head, body_l, end) = (self.new_label("fill"), self.new_label("fillbody"), self.new_label("endfill"));
                self.start(&head);
                let k = self.tmp();
                self.emit(&format!("{k} = load i64, ptr {counter}"));
                let c = self.tmp();
                self.emit(&format!("{c} = icmp ult i64 {k}, {total}"));
                self.term(&format!("br i1 {c}, label %{body_l}, label %{end}"));
                self.start(&body_l);
                let f = self.tmp();
                let ell = self.ll(&el);
                self.emit(&format!("{f} = getelementptr {ell}, ptr {a}, i64 {k}"));
                self.store(&f, &v, &el);
                let k2 = self.tmp();
                self.emit(&format!("{k2} = add i64 {k}, 1"));
                self.emit(&format!("store i64 {k2}, ptr {counter}"));
                self.br(&head);
                self.start(&end);
                Ok((a, t))
            }
            Expr::Slice { base, lo, hi, inclusive, .. } => {
                let from_ptr = matches!(self.static_ty(base), Some(Ty::Ptr(_)));
                let (p, len, el) = match self.static_ty(base) {
                    // From a raw pointer: how many values there are is not known.
                    Some(Ty::Ptr(el)) => (self.expr(base)?.0, i64::MAX.to_string(), *el),
                    _ => self.view(base)?,
                };
                let last = self.tmp();
                self.emit(&format!("{last} = sub i64 {len}, 1"));
                self.dollars.push(last);
                let r = self.expr(lo).and_then(|l| Ok((l, self.expr(hi)?)));
                self.dollars.pop();
                let ((lv, lt), (hv, ht)) = r?;
                let l = self.to_i64(&lv, &lt);
                let h = self.to_i64(&hv, &ht);
                let end = if *inclusive {
                    let x = self.tmp();
                    self.emit(&format!("{x} = add i64 {h}, 1"));
                    x
                } else {
                    h.clone()
                };
                if !self.info.proven_indexes.contains(&(span.start, span.end)) {
                    // Without a sign, so an index below 0 is a very big one.
                    let b1 = self.tmp();
                    self.emit(&format!("{b1} = icmp ugt i64 {l}, {end}"));
                    let bad = if from_ptr {
                        b1
                    } else {
                        let (b2, b3) = (self.tmp(), self.tmp());
                        self.emit(&format!("{b2} = icmp ugt i64 {end}, {len}"));
                        self.emit(&format!("{b3} = or i1 {b1}, {b2}"));
                        b3
                    };
                    let s = self.at(span);
                    self.st.decls.insert("declare void @flint_panic_slice(i64, i64, i1, i64, ptr)".into());
                    self.panic_call_if(&bad, &format!("call void @flint_panic_slice(i64 {l}, i64 {h}, i1 {inclusive}, i64 {len}, ptr {s})"));
                }
                let (q, n) = (self.tmp(), self.tmp());
                let ell = self.ll(&el);
                self.emit(&format!("{q} = getelementptr {ell}, ptr {p}, i64 {l}"));
                self.emit(&format!("{n} = sub i64 {end}, {l}"));
                let (s1, s2) = (self.tmp(), self.tmp());
                self.emit(&format!("{s1} = insertvalue {{ ptr, i64 }} poison, ptr {q}, 0"));
                self.emit(&format!("{s2} = insertvalue {{ ptr, i64 }} {s1}, i64 {n}, 1"));
                Ok((s2, Ty::Slice(Box::new(el))))
            }
            Expr::StructLit { name, targs, fields } => {
                // The struct type: plain, with written type arguments, from the context or from the values.
                let known = if self.ctx.gstructs.contains_key(&name.0) {
                    if !targs.is_empty() {
                        let te = TypeExpr::Generic { name: name.0.clone(), args: targs.clone(), mark: Mode::Read };
                        match self.ty_of(&te) {
                            Some(t) => Some(t),
                            None => return self.fail(span, "this struct"),
                        }
                    } else {
                        hint.clone().filter(|h| matches!(h, Ty::Struct(n) if self.ctx.insts.borrow().get(n).is_some_and(|i| i.0 == name.0)))
                    }
                } else if self.ctx.has_struct(&name.0) {
                    Some(Ty::Struct(name.0.clone()))
                } else {
                    return self.fail(span, "this struct");
                };
                // Values are computed in the order they are written.
                let mut vals = Vec::new();
                let decl0 = known.as_ref().map(|t| match t {
                    Ty::Struct(n) => self.ctx.sfields(n),
                    _ => Vec::new(),
                });
                for (f, v) in fields {
                    let ft = decl0.as_ref().and_then(|d| d.iter().find(|(n, _)| *n == f.0).map(|(_, t)| t.clone()));
                    // `View { p = pl }` with `&'a Player p;`: the address of `pl`.
                    if self.info.kept_borrows.contains(&(v.1.start, v.1.end)) {
                        let place = match &v.0 {
                            Expr::MutOf(x) => (**x).clone(),
                            _ => v.clone(),
                        };
                        // `Image { data = s }` with `&'a u8[] data;`: the slice itself.
                        let slice = match &ft {
                            Some(Ty::Slice(_)) => ft.clone(),
                            Some(Ty::Ptr(t)) if matches!(**t, Ty::Slice(_)) => Some((**t).clone()),
                            _ => None,
                        };
                        if let Some(t) = slice {
                            let s = self.slice_value(&place, &t)?;
                            vals.push((f.0.clone(), (s, ft.unwrap_or(t))));
                            continue;
                        }
                        let (a, t) = self.addr_of(&place)?;
                        vals.push((f.0.clone(), (a, Ty::Ptr(Box::new(t)))));
                        continue;
                    }
                    let val = self.expr_with(v, ft)?;
                    self.hold(v, &val);
                    vals.push((f.0.clone(), val));
                }
                let t = match known {
                    Some(t) => t,
                    None => {
                        let g = self.ctx.gstructs[&name.0].clone();
                        let params: Vec<String> = g.generics.iter().map(|p| p.name.0.clone()).collect();
                        let mut env = Vec::new();
                        for (fname, (_, vt)) in &vals {
                            if let Some(fd) = g.fields.iter().find(|f| f.name.0 == *fname) {
                                let vt = match vt {
                                    Ty::Ptr(inner) if self.ctx.borrow_fields.contains(&(name.0.clone(), fname.clone())) => &**inner,
                                    vt => vt,
                                };
                                unify(self.ctx, &fd.ty.0, vt, &params, &mut env);
                            }
                        }
                        bind_fn_bounds(self.ctx, &g.wheres, &params, &mut env);
                        let args: Option<Vec<Ty>> = params.iter().map(|p| env.iter().find(|(n, _)| n == p).map(|(_, t)| t.clone())).collect();
                        match args.and_then(|a| self.ctx.instance(&name.0, a)) {
                            Some(t) => t,
                            None => return self.fail(span, "a generic struct whose type arguments cannot be found (write them: `Pair<i32, i32> { ... }`)"),
                        }
                    }
                };
                let Ty::Struct(sn) = &t else { return self.fail(span, "this struct") };
                let decl = self.ctx.sfields(sn);
                let a = self.alloca(&t, "struct");
                let tl = self.ll(&t);
                for (fname, (v, vt)) in vals {
                    let Some(i) = decl.iter().position(|(n, _)| *n == fname) else { return self.fail(span, "this field") };
                    if self.ctx.is_union(sn) {
                        self.store(&a, &v, &vt);
                        continue;
                    }
                    let f = self.tmp();
                    self.emit(&format!("{f} = getelementptr {tl}, ptr {a}, i32 0, i32 {i}"));
                    self.store(&f, &v, &vt);
                }
                self.temp(&a, &t);
                Ok((a, t))
            }
            Expr::Variant { ty, targs, variant, args, .. } => {
                let (a, t) = self.variant_expr(ty, targs, variant, args, hint, span)?;
                if t.is_mem() {
                    self.temp(&a, &t);
                }
                Ok((a, t))
            }
            Expr::AddrOf { inner, .. } => {
                let (mut a, t) = self.addr_of(inner)?;
                if self.info.const_copies.contains(&(inner.1.start, inner.1.end)) {
                    // `&mut MAX`: a copy of the `const` is lent.
                    if self.ctx.needs_drop(&t) {
                        return self.fail(span, "a borrow of a `const` of this type");
                    }
                    let copy = self.alloca(&t, "const");
                    self.copy_mem(&copy, &a, &t);
                    a = copy;
                }
                // `&s`, `&a[0..2]`: a `&T[]` is the slice itself.
                let v = if let Ty::Slice(_) = t { self.load(&a, &t) } else { a };
                Ok((v, Ty::Ptr(Box::new(t))))
            }
            Expr::Deref(_) => {
                let (a, t) = self.addr_of(e)?;
                Ok((self.load(&a, &t), t))
            }
            Expr::PtrCast { ty, inner } => {
                // `(*mut u32)0x40021000`: a fixed address.
                let Some(t @ Ty::Ptr(_)) = self.ty_of(&ty.0) else { return self.fail(&ty.1, "a pointer of this type") };
                let (v, from) = self.expr(inner)?;
                // `(*const u8)p` – another pointer type: the same address.
                if let Ty::Ptr(_) = from {
                    return Ok((v, t));
                }
                let n = self.cast(&v, &from, &I64);
                let r = self.tmp();
                self.emit(&format!("{r} = inttoptr i64 {n} to ptr"));
                Ok((r, t))
            }
            Expr::DerefIncDec { target, increment, prefix } => {
                let (slot, t) = self.addr_of(target)?;
                let old = self.load(&slot, &t);
                let new = self.step(&old, &t, *increment, span);
                self.store(&slot, &new, &t);
                Ok((if *prefix { new } else { old }, t))
            }
            Expr::Try(inner) => self.try_expr(inner, span),
            Expr::Call(callee, args) if matches!(&callee.0, Expr::Var(n) if (n == "Ok" || n == "Err") && self.var(n).is_none()) => {
                let ok = matches!(&callee.0, Expr::Var(n) if n == "Ok");
                let (a, t) = self.result_expr(ok, args, hint, span)?;
                self.temp(&a, &t);
                Ok((a, t))
            }
            Expr::Call(callee, args) => self.call(callee, args, span, hint),
            Expr::Str(text) => Ok((self.str_const(text), Ty::Str)),
            Expr::Bytes(b) => {
                let t = Ty::Array(Box::new(Ty::Int(8, Sg::U)), b.len() as u64);
                Ok((self.st.bytes(b), t))
            }
            Expr::Lambda(f) if self.info.closures.contains_key(&(span.start, span.end)) => self.closure_lit(f, span),
            Expr::Lambda(f) => {
                let name = self.lambda_name("lambda", span);
                let sig = match signature(self.ctx, f, None, &self.env) {
                    Ok(s) => s,
                    Err(d) => {
                        self.errs.push(d);
                        return Err(());
                    }
                };
                self.st.lambdas.entry(name.clone()).or_insert(((**f).clone(), self.env.clone(), None));
                Ok((symbol(&name), Self::fn_ty(&sig)))
            }
            Expr::MethodCall { recv, method, args, path, .. } => self.method_call(recv, method, args, *path, span),
            _ => self.fail(span, "this expression"),
        }
    }

    /// The name of the lambda at `span`: in generic code every instance has its own.
    fn lambda_name(&self, kind: &str, span: &Span) -> String {
        let name = format!("#{kind}.{}.{}", file_stem(&self.project.files[self.module].module), span.start);
        if self.env.is_empty() { name } else { format!("{name}<{}>", self.env.iter().map(|(_, t)| mangle(t)).collect::<Vec<_>>().join(",")) }
    }

    /// The struct type of the closure written at `span`.
    fn closure_ty(&self, f: &Func, span: &Span) -> Option<Ty> {
        let info = self.info.closures.get(&(span.start, span.end))?;
        let name = self.lambda_name("closure", span);
        if !self.ctx.has_struct(&name) {
            let sig = signature(self.ctx, f, None, &self.env).ok()?;
            let captures: Vec<(String, Ty, Kept)> = info.captures.iter().map(|c| Some((c.name.clone(), self.static_ty(&c.from)?, c.kept))).collect::<Option<_>>()?;
            let fields = captures.iter().map(|(n, t, k)| (n.clone(), if kept_by_address(t, *k) { Ty::Ptr(Box::new(Ty::Int(8, Sg::U))) } else { t.clone() })).collect();
            self.ctx.structs.borrow_mut().insert(name.clone(), (info.copy, fields));
            let symbol = symbol(&self.lambda_name("lambda", span));
            self.ctx.closures.borrow_mut().insert(name.clone(), ClosureDef { symbol, sig, captures, once: info.once });
        }
        Some(Ty::Struct(name))
    }

    /// A closure: the addresses of the variables it borrows and the values it takes.
    fn closure_lit(&mut self, f: &Func, span: &Span) -> R<(String, Ty)> {
        if let Err(d) = signature(self.ctx, f, None, &self.env) {
            self.errs.push(d);
            return Err(());
        }
        let Some(t @ Ty::Struct(_)) = self.closure_ty(f, span) else { return self.fail(span, "this lambda") };
        let Ty::Struct(name) = &t else { unreachable!() };
        let def = self.ctx.closures.borrow()[name].clone();
        self.st.lambdas.entry(self.lambda_name("lambda", span)).or_insert((f.clone(), self.env.clone(), Some(name.clone())));
        let (a, tl) = (self.alloca(&t, "closure"), self.ll(&t));
        let places: Vec<Spanned<Expr>> = self.info.closures[&(span.start, span.end)].captures.iter().map(|c| c.from.clone()).collect();
        for (i, ((_, vt, kept), place)) in def.captures.iter().zip(&places).enumerate() {
            let (from, _) = self.addr_of(place)?;
            let to = self.tmp();
            self.emit(&format!("{to} = getelementptr {tl}, ptr {a}, i32 0, i32 {i}"));
            if kept_by_address(vt, *kept) {
                self.emit(&format!("store ptr {from}, ptr {to}"));
                continue;
            }
            let v = self.load(&from, vt);
            self.store(&to, &v, vt);
            if *kept == Kept::Moved {
                self.part_gone(place);
            }
        }
        self.temp(&a, &t);
        Ok((a, t))
    }

    /// Calls a function value (`f`) or a closure (at the address `f`).
    fn call_value(&mut self, callee: &Span, f: &str, ft: &Ty, args: &[Spanned<Expr>], span: &Span) -> R<(String, Ty)> {
        let closure = match ft {
            Ty::Struct(n) => self.ctx.closures.borrow().get(n).cloned(),
            _ => None,
        };
        let Some(sig) = self.ctx.sig_of(ft) else { return self.fail(span, "this call") };
        let mut vals = Vec::new();
        for (a, (m, t)) in args.iter().zip(&sig.params) {
            vals.push(self.arg(a, *m, t)?);
        }
        let Some(c) = closure else { return self.emit_call_to(f, &sig, vals) };
        vals.insert(0, format!("ptr {f}"));
        if c.once {
            self.claim(f, ft);
        }
        let r = self.emit_call_to(&c.symbol, &sig, vals)?;
        // The call took the closure (`FnOnce`), which could be called more often.
        if !c.once && self.info.moves.contains(&(callee.start, callee.end)) {
            self.drop_at(f, ft);
        }
        Ok(r)
    }

    /// The type named in `Type::f()` (a struct or enum that is not generic).
    fn named_ty(&self, name: &str) -> Option<Ty> {
        if self.ctx.has_struct(name) {
            return Some(Ty::Struct(name.to_string()));
        }
        self.ctx.enums.get(name).filter(|e| e.0.generics.is_empty()).map(|_| Ty::Enum(name.to_string(), Vec::new()))
    }

    /// The function a call `callee(args)` calls: its name (or generic code) and type arguments.
    fn call_target(&self, callee: &Spanned<Expr>, args: &[Spanned<Expr>], span: &Span) -> Option<(String, Vec<(String, Ty)>)> {
        let (key, mut env) = match &callee.0 {
            Expr::Var(n) if self.var(n).is_none() => (n.clone(), Vec::new()),
            Expr::GenericFn { name, targs } => {
                let g = self.ctx.gfns.get(&name.0)?;
                let env = g.params.iter().zip(targs).map(|(p, t)| Some((p.clone(), self.ty_of(&t.0)?))).collect::<Option<Vec<_>>>()?;
                (name.0.clone(), env)
            }
            Expr::Path { ty, targs, name, .. } => {
                let owner = if targs.is_empty() {
                    // `string::format`: a built-in type with functions from an `impl`.
                    self.named_ty(&ty.0).or_else(|| Ty::prim(&ty.0))?
                } else {
                    self.ty_of(&TypeExpr::Generic { name: ty.0.clone(), args: targs.clone(), mark: Mode::Read })?
                };
                let (key, env) = self.method_target(&owner, &name.0)?;
                return Some(self.method_args_env(key, env, args, Some(span)));
            }
            _ => return None,
        };
        if self.ctx.fns.contains_key(&key) {
            return Some((key, Vec::new()));
        }
        let g = self.ctx.gfns.get(&key)?;
        let pack = g.func.params.last().filter(|p| p.pack).map(|p| (g.func.params.len() - 1, pack_name(&p.ty.0).to_string()));
        for (a, p) in args.iter().zip(&g.func.params).filter(|(_, p)| !p.pack) {
            if let Some(t) = self.static_ty(a) {
                unify(self.ctx, &p.ty.0, &t, &g.params, &mut env);
            }
        }
        bind_fn_bounds(self.ctx, &g.func.wheres, &g.params, &mut env);
        self.known_types(span, &g.params, &mut env);
        if let Some((pi, pname)) = &pack {
            // `log(1, "a")`: the pack's types are those of the values after the fixed parameters.
            for (i, a) in args.iter().skip(*pi).enumerate() {
                let t = self.info.pack_types.get(&(a.1.start, a.1.end)).and_then(|t| Ty::from_type(*t)).or_else(|| self.static_ty(a));
                env.push((format!("{pname}#{i}"), t?));
            }
        }
        g.params.iter().filter(|p| pack.as_ref().is_none_or(|(_, n)| n != *p)).all(|p| env.iter().any(|(n, _)| n == p)).then_some((key, env))
    }

    /// The method `recv.method(...)` calls (or `Type::method(...)` with `path`).
    fn method_target_of(&self, recv: &Spanned<Expr>, method: &Spanned<String>, path: bool, args: &[Spanned<Expr>], span: &Span) -> Option<(String, Vec<(String, Ty)>)> {
        let (key, env) = self.method_target_of_type(recv, method, path)?;
        Some(self.method_args_env(key, env, args, Some(span)))
    }

    /// The type parameters that only the place of the result of a call tells
    /// (`Option<i32> x = try seq.next();`), as the checker found them.
    fn known_types(&self, call: &Span, params: &[String], env: &mut Vec<(String, Ty)>) {
        for (n, t) in self.info.call_types.get(&(call.start, call.end)).into_iter().flatten() {
            if params.contains(n) && self.info.bound_types.contains(&(call.start, call.end)) {
                if let Some(t) = self.ctx.ty_in(t, &self.env) {
                    env.retain(|(m, _)| m != n);
                    env.push((n.clone(), t));
                }
            } else if params.contains(n) && !env.iter().any(|(m, _)| m == n) {
                env.extend(self.ctx.ty_in(t, &self.env).map(|t| (n.clone(), t)));
            }
        }
    }

    /// The type parameters of a method of its own (`File::open<P>(P path)`), from the arguments.
    fn method_args_env(&self, key: String, mut env: Vec<(String, Ty)>, args: &[Spanned<Expr>], call: Option<&Span>) -> (String, Vec<(String, Ty)>) {
        if let Some(g) = self.ctx.gfns.get(&key) {
            if g.params.iter().any(|p| !env.iter().any(|(n, _)| n == p)) {
                for (a, p) in args.iter().zip(&g.func.params).filter(|(_, p)| !p.pack) {
                    if let Some(t) = self.static_ty(a) {
                        unify(self.ctx, &p.ty.0, &t, &g.params, &mut env);
                    }
                }
                bind_fn_bounds(self.ctx, &g.func.wheres, &g.params, &mut env);
                if let Some(span) = call {
                    self.known_types(span, &g.params, &mut env);
                }
            }
            // A variadic method (`out.format("{0}", x)`): the types of the values of its pack.
            if let Some(p) = g.func.params.last().filter(|p| p.pack) {
                let (pi, pname) = (g.func.params.len() - 1, pack_name(&p.ty.0).to_string());
                for (i, a) in args.iter().skip(pi).enumerate() {
                    let t = self.info.pack_types.get(&(a.1.start, a.1.end)).and_then(|t| Ty::from_type(*t)).or_else(|| self.static_ty(a));
                    if let Some(t) = t {
                        env.push((format!("{pname}#{i}"), t));
                    }
                }
            }
        }
        (key, env)
    }

    fn method_target_of_type(&self, recv: &Spanned<Expr>, method: &Spanned<String>, path: bool) -> Option<(String, Vec<(String, Ty)>)> {
        let t = if path {
            match &recv.0 {
                Expr::Var(t) => self.named_ty(t)?,
                _ => return None,
            }
        } else {
            self.derefed_ty(self.static_ty(recv)?, &method.1)?
        };
        let plain = self.plain_method(&method.0, &method.1);
        self.method_target(&t, &method.0).filter(|_| plain != Some(false)).or_else(|| {
            if plain == Some(true) {
                return None;
            }
            // Several impls of a generic trait (`scale[f64]`, `scale[V]`).
            let v = self.method_variant(&t, &method.0, &method.1)?;
            self.method_target(&t, &v)
        })
    }

    /// For a method of a trait with default types (`equals` of `Equatable<T = Self>`):
    /// whether a call in generic code is of the plain trait. `None`: another method.
    fn plain_method(&self, method: &str, key: &Span) -> Option<bool> {
        if !self.info.default_trait_methods.contains(method) {
            return None;
        }
        let at = (key.start, key.end);
        let (Some(hint), Some(default)) = (self.info.variant_hints.get(&at), self.info.variant_defaults.get(&at)) else {
            return if self.info.variant_hints.contains_key(&at) { None } else { Some(true) };
        };
        Some(self.hint_here(hint) == self.hint_here(default))
    }

    /// The trait's arguments as the checker wrote them, with the types that the type
    /// parameters have here, in a form that can be compared (see `plain_text`).
    fn hint_here(&self, hint: &str) -> String {
        plain_text(&self.hint_text(hint))
    }

    fn hint_text(&self, hint: &str) -> String {
        plain_marks(&replace_words(hint, |w| self.env.iter().find(|(n, _)| n == w).map(|(_, t)| type_text(t))))
    }

    /// `m[args]` of type `t` for a call of `m` from generic code: the only one,
    /// or the one for the trait arguments the checker knew there.
    fn method_variant(&self, t: &Ty, method: &str, key: &Span) -> Option<String> {
        let name = match t {
            Ty::Struct(n) => Some(self.ctx.insts.borrow().get(n).map(|i| i.0.clone()).unwrap_or(n.clone())),
            Ty::Enum(n, _) => Some(n.clone()),
            Ty::Int(..) | Ty::F32 | Ty::F64 | Ty::Bool | Ty::Char | Ty::Str | Ty::Slice(_) => Some(mangle(t)),
            _ => None,
        };
        // (the method, the trait's arguments in its name)
        let mut found: Vec<(String, String)> = Vec::new();
        if let Some(name) = &name {
            let prefix = format!("{name}::{method}[");
            found = self
                .ctx
                .fns
                .keys()
                .chain(self.ctx.gfns.keys())
                // (default bodies the impls did not write)
                .chain(self.ctx.defaults.keys())
                .filter(|k| k.starts_with(&prefix))
                .map(|k| (k[name.len() + 2..].to_string(), k[prefix.len()..k.len() - 1].to_string()))
                .collect();
            found.sort();
            found.dedup();
        }
        if let Ty::Slice(e) = t {
            // `impl<T> AsRef<T[]> for T[]`: with `T` = the type of the elements.
            for o in &self.ctx.slice_owners {
                let prefix = format!("{o}::{method}[");
                let mut all: Vec<(String, String)> = self
                    .ctx
                    .gfns
                    .keys()
                    .filter(|k| k.starts_with(&prefix))
                    .map(|k| (k[o.len() + 2..].to_string(), replace_word(&k[prefix.len()..k.len() - 1], o.trim_end_matches("[]"), &mangle(e))))
                    .collect();
                all.sort();
                found.extend(all);
            }
        }
        if let Ty::Tuple(_) | Ty::Result(..) = t {
            // `impl<A, B> Convert<A> for (A, B)`: with `A` = the type of this part.
            for (o, params, te) in self.ctx.tuple_owners.iter().filter(|o| self.ctx.tuple_names(t).contains(&o.0)) {
                let prefix = format!("{o}::{method}[");
                let mut env = Vec::new();
                unify(self.ctx, te, t, params, &mut env);
                let args = |k: &str| env.iter().fold(k[prefix.len()..k.len() - 1].to_string(), |a, (n, t)| replace_word(&a, n, &mangle(t)));
                let mut all: Vec<(String, String)> =
                    self.ctx.fns.keys().chain(self.ctx.gfns.keys()).filter(|k| k.starts_with(&prefix)).map(|k| (k[o.len() + 2..].to_string(), args(k))).collect();
                all.sort();
                all.dedup();
                found.extend(all);
            }
        }
        // Methods of blanket impls (`impl<T> Borrow<T> for T`), with `T` = this type.
        let tn = name.unwrap_or_else(|| mangle(t));
        let mut blanket: Vec<(String, String)> = self
            .info
            .blanket_methods
            .iter()
            .filter_map(|(m, owner)| {
                let args = if m == method { String::new() } else { m.strip_prefix(method)?.strip_prefix('[')?.strip_suffix(']')?.to_string() };
                Some((m.clone(), replace_word(&args, owner, &tn)))
            })
            .collect();
        blanket.sort();
        found.extend(blanket);
        if let Some(hint) = self.info.variant_hints.get(&(key.start, key.end)) {
            // Type parameters in the hint (`Q` of `K : Borrow<Q>`): their types here.
            let text = self.hint_text(hint);
            let hint = plain_text(&text);
            let last = |s: &str| s.split(',').map(|p| p.rsplit("::").next().unwrap_or(p).to_string()).collect::<Vec<_>>().join(",");
            let same = |f: &dyn Fn(&str) -> bool| found.iter().find(|(_, a)| f(a));
            if let Some((k, _)) = same(&|a| plain_text(a) == hint).or_else(|| same(&|a| last(&plain_text(a)) == last(&hint))) {
                return Some(k.clone());
            }
            // `impl<T> Mix<G<T>> for A`: for the arguments `G<bool>`.
            for short in [false, true] {
                let fits = |(k, a): &&(String, String)| {
                    let key = k.strip_prefix(method).unwrap_or_default();
                    self.info.variant_params.get(key).is_some_and(|ps| fits_pattern(&plain_marks(a), &text, ps, short).is_some())
                };
                if let Some((k, _)) = found.iter().find(fits) {
                    return Some(k.clone());
                }
            }
        }
        found.into_iter().next().map(|(k, _)| k)
    }

    /// The signature of the function a call expression calls.
    fn call_sig(&self, e: &Spanned<Expr>) -> Option<Sig> {
        let (key, env) = match &e.0 {
            Expr::Call(callee, args) if self.call_target(callee, args, &e.1).is_none() => return self.static_ty(callee).and_then(|t| self.ctx.sig_of(&t)),
            Expr::Call(callee, args) => self.call_target(callee, args, &e.1)?,
            Expr::MethodCall { recv, method, args, .. } if self.info.builtin_statics.contains_key(&(e.1.start, e.1.end)) => {
                // `string::format(...)`: a function from an `impl` for a built-in type.
                let Expr::Var(tn) = &recv.0 else { return None };
                let callee = (Expr::Path { ty: (tn.clone(), recv.1.clone()), targs: Vec::new(), name: method.clone(), fn_targs: Vec::new() }, recv.1.start..method.1.end);
                self.call_target(&callee, args, &e.1)?
            }
            Expr::MethodCall { method, args, .. } if self.info.trait_statics.contains_key(&(e.1.start, e.1.end)) => {
                // `T::make()`: the function of the type `T` is here.
                let param = &self.info.trait_statics[&(e.1.start, e.1.end)];
                let (key, env) = self.static_target(&self.env.iter().find(|(n, _)| n == param)?.1, &method.0, &e.1)?;
                self.method_args_env(key, env, args, Some(&e.1))
            }
            Expr::MethodCall { recv, method, path, args, .. } => match self.method_target_of(recv, method, *path, args, &e.1) {
                Some(t) => t,
                None if !path => {
                    // A field holding a function.
                    let Ty::Struct(n) = self.static_ty(recv)? else { return None };
                    return self.ctx.sig_of(&self.ctx.sfields(&n).into_iter().find(|(f, _)| *f == method.0)?.1);
                }
                None => return None,
            },
            _ => return None,
        };
        self.peek_sig(&key, &env).map(|s| self.lent_sig(s, &e.1))
    }

    /// `&mut T fn` of generic code called for a `T` that is borrowed without a
    /// type of its own: the call at `span` gives a `mut Player`. The code is the same.
    fn lent_sig(&self, mut sig: Sig, span: &Span) -> Sig {
        if let (Ty::Ptr(t), true) = (&sig.ret, self.info.ref_rets.contains(&(span.start, span.end))) {
            sig.ret = (**t).clone();
            sig.how = Ret::Borrow;
        }
        sig
    }

    /// The type of a place expression without generating code (for method names).
    fn static_ty(&self, e: &Spanned<Expr>) -> Option<Ty> {
        match &e.0 {
            Expr::Var(n) => self.var(n).map(|v| v.t).or_else(|| self.ctx.fns.get(n).map(Self::fn_ty)),
            Expr::Lambda(f) if self.info.closures.contains_key(&(e.1.start, e.1.end)) => self.closure_ty(f, &e.1),
            Expr::Lambda(f) => signature(self.ctx, f, None, &self.env).ok().map(|s| Self::fn_ty(&s)),
            Expr::Int(_) | Expr::Float(_) => self.lit_ty(&e.1),
            Expr::Bool(_) => Some(Ty::Bool),
            Expr::Char(_) => Some(Ty::Char),
            Expr::Unary(UnOp::Not, i) => self.static_ty(i),
            Expr::Unary(UnOp::Neg, i) => self.static_ty(i),
            Expr::Cast { ty, .. } => Ty::prim(&ty.0).or_else(|| self.named_ty(&ty.0)),
            Expr::Str(_) => Some(Ty::Str),
            Expr::Bytes(b) => Some(Ty::Array(Box::new(Ty::Int(8, Sg::U)), b.len() as u64)),
            Expr::Binary(a, op, _) => match op {
                BinOp::Add if self.static_ty(a).is_some_and(|t| self.is_text(&t)) => Some(self.string_ty()),
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => self.static_ty(a),
                BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => self.static_ty(a),
                _ => Some(Ty::Bool),
            },
            Expr::Ternary(_, a, _) => self.static_ty(a),
            Expr::Match { arms, .. } => self.info.match_types.get(&(e.1.start, e.1.end)).and_then(|t| self.ty_of(t)).or_else(|| arms.iter().find_map(|a| if let Some((Stmt::Value(v), _)) = a.body.last() { self.static_ty(v) } else { None })),
            Expr::AddrOf { inner, .. } => Some(Ty::Ptr(Box::new(self.static_ty(inner)?))),
            Expr::Deref(inner) => match self.static_ty(inner)? {
                Ty::Ptr(e) => Some(*e),
                t => self.derefed_ty(t, &e.1).filter(|_| self.deref_steps(&e.1).is_some()),
            },
            Expr::PtrCast { ty, .. } => self.ty_of(&ty.0),
            Expr::Tuple(items) => Some(Ty::Tuple(items.iter().map(|i| self.static_ty(i)).collect::<Option<_>>()?)),
            Expr::Array(items) => Some(Ty::Array(Box::new(self.static_ty(items.first()?)?), items.len() as u64)),
            Expr::Slice { base, .. } => match self.static_ty(base)? {
                Ty::Array(e, _) | Ty::Slice(e) | Ty::Ptr(e) => Some(Ty::Slice(e)),
                // A `Sliceable` type (`list[1..$]`): what its `slice` method gives.
                t if matches!(t, Ty::Struct(_)) && self.method_target(&t, "slice").is_some() => {
                    let (key, env) = self.method_target(&t, "slice")?;
                    self.peek_sig(&key, &env).map(|s| s.ret)
                }
                t => Some(Ty::Slice(Box::new(self.view_elem_ty(&t)?))),
            },
            Expr::Field { base, field } => match self.derefed_ty(self.static_ty(base)?, &field.1)? {
                Ty::Struct(s) => self.ctx.sfields(&s).into_iter().find(|(n, _)| *n == field.0).map(|(_, t)| match t {
                    // A field that keeps a borrow: the borrowed value.
                    Ty::Ptr(inner) if self.ctx.is_borrow_field(&s, &field.0) => *inner,
                    t => t,
                }),
                Ty::Tuple(items) => items.get(field.0.parse::<usize>().ok()?).cloned(),
                _ => None,
            },
            Expr::Index { base, index } => match self.info.index_calls.get(&(index.1.start, index.1.end)) {
                Some(m) => {
                    let mut bt = self.static_ty(base)?;
                    for _ in self.info.index_derefs.get(&(index.1.start, index.1.end)).cloned().unwrap_or_default() {
                        bt = self.deref_ty(&bt)?;
                    }
                    let (key, env) = self.method_target(&bt, m)?;
                    // `impl<K, V, Q> Index<Q>`: `Q` from the key.
                    let (key, env) = self.method_args_env(key, env, std::slice::from_ref(index), None);
                    self.peek_sig(&key, &env).map(|s| s.ret)
                }
                None => self.view_elem_ty(&self.static_ty(base)?),
            },
            Expr::StructLit { name, targs, fields } if self.ctx.gstructs.contains_key(&name.0) => {
                // A generic struct written without a type: its type arguments from the values
                // (`(3..<3).isEmpty()` is a `Range<i32>`).
                if !targs.is_empty() {
                    return self.ty_of(&TypeExpr::Generic { name: name.0.clone(), args: targs.clone(), mark: Mode::Read });
                }
                let g = self.ctx.gstructs[&name.0].clone();
                let params: Vec<String> = g.generics.iter().map(|p| p.name.0.clone()).collect();
                let mut env = Vec::new();
                for (f, v) in fields {
                    if let (Some(fd), Some(vt)) = (g.fields.iter().find(|fd| fd.name.0 == f.0), self.static_ty(v)) {
                        unify(self.ctx, &fd.ty.0, &vt, &params, &mut env);
                    }
                }
                bind_fn_bounds(self.ctx, &g.wheres, &params, &mut env);
                let args: Option<Vec<Ty>> = params.iter().map(|p| env.iter().find(|(n, _)| n == p).map(|(_, t)| t.clone())).collect();
                self.ctx.instance(&name.0, args?)
            }
            Expr::StructLit { name, .. } => Some(Ty::Struct(name.0.clone())),
            // `Color::parse(text)` – a function of the enum, not a variant.
            Expr::Variant { ty, targs, variant, args, .. } if self.ctx.enums.get(&ty.0).is_some_and(|(d, ..)| d.variants.iter().all(|v| v.name.0 != variant.0)) => {
                if let Some(s) = self.ctx.fns.get(&format!("{}::{}", ty.0, variant.0)) {
                    return Some(s.ret.clone());
                }
                let VariantArgs::Tuple(a, _) = args else { return None };
                self.static_ty(&(Expr::Call(Box::new(enum_fn_path(ty, targs, variant, &e.1)), a.clone()), e.1.clone()))
            }
            Expr::Variant { ty, targs, .. } if targs.is_empty() => self.named_ty(&ty.0).or_else(|| self.variant_ty(&e.1)),
            Expr::Variant { ty, targs, .. } => self.ty_of(&TypeExpr::Generic { name: ty.0.clone(), args: targs.clone(), mark: Mode::Read }),
            Expr::MethodCall { recv, method, path, .. } if self.info.builtins.contains(&(e.1.start, e.1.end)) => match method.0.as_str() {
                "toString" | "format" if !path || matches!(&recv.0, Expr::Var(n) if n == "string") => Some(self.string_ty()),
                "parse" => match &recv.0 {
                    Expr::Var(n) => Some(Ty::Result(Box::new(Ty::prim(n)?), Box::new(Ty::Str))),
                    _ => None,
                },
                "compare" => Some(I32),
                "equals" | "isSome" | "isNone" | "isOk" | "isErr" => Some(Ty::Bool),
                "unwrap" | "expect" | "or" => match self.static_ty(recv)? {
                    Ty::Result(a, _) => Some(*a),
                    Ty::Enum(n, a) if n == "Option" => match a.first().cloned() {
                        // `m.get(k).unwrap()` of an `Option` that keeps a borrow: the borrowed value.
                        Some(Ty::Ptr(inner)) if self.info.kept_borrows.contains(&(e.1.start, e.1.end)) => Some(*inner),
                        t => t,
                    },
                    _ => None,
                },
                _ => None,
            },
            Expr::Call(callee, args) if self.call_sig(e).is_none() => match &callee.0 {
                Expr::Path { ty, targs, name, .. } => {
                    let owner = self.path_owner(&ty.0, targs, &name.0, args, None)?;
                    let (key, env) = self.method_target(&owner, &name.0)?;
                    let (key, env) = self.method_args_env(key, env, args, Some(&e.1));
                    self.peek_sig(&key, &env).map(|s| s.ret)
                }
                _ => None,
            },
            Expr::Call(..) | Expr::MethodCall { .. } => self.call_sig(e).map(|s| s.ret),
            Expr::Own(i) | Expr::MutOf(i) => self.static_ty(i),
            Expr::Try(i) => match self.static_ty(i)? {
                Ty::Result(ok, _) => Some(*ok),
                Ty::Enum(n, a) if n == "Option" => match a.first().cloned() {
                    Some(Ty::Ptr(inner)) if self.info.kept_borrows.contains(&(e.1.start, e.1.end)) => Some(*inner),
                    t => t,
                },
                _ => None,
            },
            Expr::MutRef(p) => self.static_ty(&p.to_expr()),
            _ => None,
        }
    }

    /// `inner(args...)`: the values of this function's pack, one by one (`None`: no `...`).
    fn spread_args(&mut self, args: &[Spanned<Expr>], span: &Span) -> R<Option<Vec<Spanned<Expr>>>> {
        if !args.iter().any(|a| matches!(&a.0, Expr::Spread(_)) || matches!(&a.0, Expr::MutOf(i) if matches!(i.0, Expr::Spread(_)))) {
            return Ok(None);
        }
        let (name, n) = match &self.pack {
            Some((p, _, n)) => (p.clone(), *n),
            None => return self.fail(span, "this call"),
        };
        let mut list = Vec::new();
        for a in args {
            match &a.0 {
                Expr::Spread(_) => list.extend((0..n).map(|i| (Expr::Var(format!("{name}#{i}")), a.1.clone()))),
                Expr::MutOf(inner) if matches!(inner.0, Expr::Spread(_)) => {
                    list.extend((0..n).map(|i| (Expr::MutOf(Box::new((Expr::Var(format!("{name}#{i}")), a.1.clone()))), a.1.clone())))
                }
                _ => list.push(a.clone()),
            }
        }
        Ok(Some(list))
    }

    fn call(&mut self, callee: &Spanned<Expr>, args: &[Spanned<Expr>], span: &Span, hint: Option<Ty>) -> R<(String, Ty)> {
        if let Some(list) = self.spread_args(args, span)? {
            return self.call(callee, &list, span, hint);
        }
        if matches!(&callee.0, Expr::Var(n) if n == "panic") && self.var("panic").is_none() {
            return self.panic_call(args, span);
        }
        if let Expr::Path { ty, targs, name, .. } = &callee.0 {
            if let Some(owner) = self.path_owner(&ty.0, targs, &name.0, args, hint.as_ref()) {
                match self.method_target(&owner, &name.0) {
                    Some((key, env)) if targs.is_empty() && self.named_ty(&ty.0).is_none() => {
                        // A function of a generic struct; its type arguments come from the place the result goes to.
                        let (key, env) = self.method_args_env(key, env, args, Some(span));
                        self.note_const(&key, &env, span);
                        let Some((fname, sig)) = self.resolve(&key, env) else { return self.fail(span, "this call") };
                        let mut vals = Vec::new();
                        for (a, (m, t)) in args.iter().zip(&sig.params) {
                            vals.push(self.arg(a, *m, t)?);
                        }
                        return self.emit_call(&fname, &sig, vals, span);
                    }
                    _ => {}
                }
            }
        }
        let target = self.call_target(callee, args, span).or_else(|| {
            // A generic function whose type arguments come only from the place
            // the result goes to: `*mut u8 p = ptr::nullMut();`.
            let (Expr::Var(n), Some(h)) = (&callee.0, hint.as_ref()) else { return None };
            let g = self.ctx.gfns.get(n)?;
            let mut env = Vec::new();
            for (a, p) in args.iter().zip(&g.func.params) {
                if let Some(t) = self.static_ty(a) {
                    unify(self.ctx, &p.ty.0, &t, &g.params, &mut env);
                }
            }
            unify(self.ctx, &g.func.ret.0, h, &g.params, &mut env);
            bind_fn_bounds(self.ctx, &g.func.wheres, &g.params, &mut env);
            g.params.iter().all(|p| env.iter().any(|(n, _)| n == p)).then(|| (n.clone(), env))
        });
        if let Some((key, _)) = &target {
            if let Some(name) = key.strip_prefix("std::core::atomic") {
                if self.ctx.gfns.get(key.as_str()).is_some_and(|g| g.func.intrinsic) {
                    return self.atomic_intrinsic(&format!("atomic{name}"), args, span);
                }
            }
        }
        let Some((key, env)) = target else {
            // A function value: a variable, a field, the result of a call.
            let (f, ft) = self.expr(callee)?;
            return self.call_value(&callee.1, &f, &ft, args, span);
        };
        self.note_const(&key, &env, span);
        let Some((name, sig)) = self.resolve(&key, env) else { return self.fail(span, "this call") };
        let mut vals = Vec::new();
        for (a, (m, t)) in args.iter().zip(&sig.params) {
            vals.push(self.arg(a, *m, t)?);
        }
        if self.ctx.c_variadic.contains(&name) {
            // The arguments of `...`, widened as C does: small integers and
            // `bool` to `int`, `f32` to `double`.
            let mut extra = Vec::new();
            for a in &args[sig.params.len().min(args.len())..] {
                let (v, t) = self.expr(a)?;
                let (v, t) = match &t {
                    Ty::Int(b, _) if *b < 32 => (self.cast(&v, &t, &I32), I32),
                    Ty::Bool => {
                        let r = self.tmp();
                        self.emit(&format!("{r} = zext i1 {v} to i32"));
                        (r, I32)
                    }
                    Ty::F32 => (self.cast(&v, &t, &Ty::F64), Ty::F64),
                    _ => (v, t),
                };
                extra.push(format!("{} {v}", self.ll(&t)));
            }
            self.c_extra = Some(extra);
        }
        self.emit_call(&name, &sig, vals, span)
    }

    fn method_call(&mut self, recv: &Spanned<Expr>, method: &Spanned<String>, args: &[Spanned<Expr>], path: bool, span: &Span) -> R<(String, Ty)> {
        if let Some(list) = self.spread_args(args, span)? {
            return self.method_call(recv, method, &list, path, span);
        }
        if let (Some(_), Expr::Var(tn)) = (self.info.builtin_statics.get(&(span.start, span.end)), &recv.0) {
            // `string::format(...)`: a function from an `impl` for a built-in type.
            let callee = (Expr::Path { ty: (tn.clone(), recv.1.clone()), targs: Vec::new(), name: method.clone(), fn_targs: Vec::new() }, recv.1.start..method.1.end);
            return self.call(&callee, args, span, None);
        }
        if method.0 == "copy" && !path && args.is_empty() && !self.info.builtins.contains(&(span.start, span.end)) {
            // `x.copy()`: a new value.
            let (v, t) = self.expr(recv)?;
            if !t.is_mem() {
                if !self.ctx.needs_clone(&t) {
                    return Ok((v, t));
                }
                let (a, b) = (self.alloca(&t, "copied"), self.alloca(&t, "copy"));
                self.store(&a, &v, &t);
                self.deep_copy(&b, &a, &t);
                return Ok((self.load(&b, &t), t));
            }
            let a = self.alloca(&t, "copy");
            self.deep_copy(&a, &v, &t);
            self.temp(&a, &t);
            return Ok((a, t));
        }
        if self.info.enum_statics.contains_key(&(span.start, span.end)) {
            return self.enum_static(args, span);
        }
        if let Some(param) = self.info.trait_statics.get(&(span.start, span.end)) {
            // `T::make()`: the function of the type `T` is here.
            let Some(t) = self.env.iter().find(|(n, _)| n == param).map(|(_, t)| t.clone()) else {
                return self.fail(span, "this function of a type parameter");
            };
            // Any type: a struct, an instance of a generic one (`List<i32>`), a number, an array.
            let Some((key, env)) = self.static_target(&t, &method.0, span) else { return self.fail(span, "this function of a type parameter") };
            let (key, env) = self.method_args_env(key, env, args, Some(span));
            self.note_const(&key, &env, span);
            let Some((fname, sig)) = self.resolve(&key, env) else { return self.fail(span, "this function of a type parameter") };
            let mut vals = Vec::new();
            for (a, (m, t)) in args.iter().zip(&sig.params) {
                vals.push(self.arg(a, *m, t)?);
            }
            return self.emit_call(&fname, &sig, vals, span);
        }
        if (method.0 == "readVolatile" || method.0 == "writeVolatile") && !path && self.info.builtins.contains(&(span.start, span.end)) {
            let (p, pt) = self.expr(recv)?;
            let Ty::Ptr(elem) = pt else { return self.fail(span, "this pointer") };
            let ll = self.ll(&elem);
            if method.0 == "readVolatile" {
                let r = self.tmp();
                self.emit(&format!("{r} = load volatile {ll}, ptr {p}"));
                return Ok((r, *elem));
            }
            let (v, _) = self.expr_with(&args[0], Some((*elem).clone()))?;
            self.emit(&format!("store volatile {ll} {v}, ptr {p}"));
            return Ok((String::new(), Ty::Void));
        }
        if (method.0 == "readUnaligned" || method.0 == "writeUnaligned") && !path && self.info.builtins.contains(&(span.start, span.end)) {
            let (p, pt) = self.expr(recv)?;
            let Ty::Ptr(elem) = pt else { return self.fail(span, "this pointer") };
            let value = match args.first() {
                Some(a) => Some(self.expr_with(a, Some((*elem).clone()))?.0),
                None => None,
            };
            let at = self.tmp();
            self.emit(&format!("{at} = getelementptr i8, ptr {p}, i64 0"));
            self.unaligned.insert(at.clone());
            return Ok(match value {
                Some(v) => {
                    self.store(&at, &v, &elem);
                    (String::new(), Ty::Void)
                }
                None => {
                    // A new value of the caller, cleaned up like the result of a call.
                    let v = self.load(&at, &elem);
                    if elem.is_mem() {
                        self.temp(&v, &elem);
                    }
                    (v, *elem)
                }
            });
        }
        if method.0 == "isNull" && !path && self.info.builtins.contains(&(span.start, span.end)) {
            let (v, _) = self.expr(recv)?;
            let r = self.tmp();
            self.emit(&format!("{r} = icmp eq ptr {v}, null"));
            return Ok((r, Ty::Bool));
        }
        if method.0 == "index" && !path && args.is_empty() && matches!(self.static_ty(recv), Some(ref t @ Ty::Enum(..)) if self.method_target(t, "index").is_none()) {
            // `day.index()`: the place of the variant in the enum.
            let (a, t) = self.addr_of(recv)?;
            let (tag, tt) = self.load_tag(&a, &t);
            let (_, vs) = self.ctx.layout(&t);
            let gl = self.ll(&tt);
            let mut r = "0".to_string();
            for (i, v) in vs.iter().enumerate() {
                let (c, x) = (self.tmp(), self.tmp());
                self.emit(&format!("{c} = icmp eq {gl} {tag}, {}", Self::tag_const(&tt, v.tag)));
                self.emit(&format!("{x} = select i1 {c}, i64 {i}, i64 {r}"));
                r = x;
            }
            return Ok((r, USIZE));
        }
        if self.info.builtins.contains(&(span.start, span.end)) {
            if let (true, Expr::Var(tname)) = (path, &recv.0) {
                if tname == "string" && method.0 == "format" {
                    let buf = self.new_text();
                    self.format_into(&buf, args, span)?;
                    return Ok(self.finish_text(&buf));
                }
                if method.0 == "parse" && args.len() == 1 {
                    return self.parse_call(tname, &args[0], span);
                }
                return self.fail(span, "this function");
            }
            if self.static_ty(recv) == Some(Ty::Writer) {
                let (out, _) = self.addr_of(recv)?;
                if method.0 == "format" {
                    self.format_into(&out, args, span)?;
                } else {
                    let (v, t) = self.expr(&args[0])?;
                    self.write_value(&out, &v, &t, &args[0].1)?;
                }
                return Ok(("0".into(), Ty::Void));
            }
            match method.0.as_str() {
                "toString" => {
                    let (v, t) = self.expr(recv)?;
                    let buf = self.new_text();
                    self.write_value(&buf, &v, &t, span)?;
                    return Ok(self.finish_text(&buf));
                }
                "compare" | "equals" if args.len() == 1 => return self.compare_call(recv, &method.0, &args[0], span),
                _ => {}
            }
            return self.builtin_method(recv, &method.0, args, span);
        }
        if !path && self.deref_steps(&method.1).is_none() {
            if let Some(Ty::Struct(n)) = self.static_ty(recv) {
                if self.ctx.sfields(&n).iter().any(|(f, t)| *f == method.0 && self.ctx.sig_of(t).is_some()) {
                    // `button.onClick()`: a field holding a function or a closure.
                    let field = (Expr::Field { base: Box::new(recv.clone()), field: method.clone() }, recv.1.start..method.1.end);
                    let (f, ft) = self.expr(&field)?;
                    return self.call_value(&field.1, &f, &ft, args, span);
                }
            }
        }
        let Some((key, env)) = self.method_target_of(recv, method, path, args, span) else {
            // `a.equals(b)` in generic code with a type that has the built-in one.
            if !path && args.len() == 1 && matches!(method.0.as_str(), "compare" | "equals") && !matches!(self.static_ty(recv), Some(Ty::Struct(_)) | None) {
                return self.compare_call(recv, &method.0, &args[0], span);
            }
            return self.fail(span, "this method call");
        };
        let Some((name, sig)) = self.resolve(&key, env) else { return self.fail(span, "this method call") };
        let mut vals = Vec::new();
        let mut params = sig.params.iter();
        if !path {
            let (m, t) = params.next().cloned().ok_or(())?;
            // The receiver is lent (or given) without `mut`/`own` written at the call.
            let (a, rt) = self.addr_of(recv)?;
            let (a, _) = self.open_derefs(a, rt, &method.1)?;
            if matches!(t, Ty::Slice(_)) || m != Mode::Mut && matches!(t, Ty::Int(..) | Ty::F32 | Ty::F64 | Ty::Bool | Ty::Char | Ty::Str) {
                // A built-in type (`impl Twice for i32`) is passed as its value.
                let v = self.load(&a, &t);
                vals.push(format!("{} {v}", self.ll(&t)));
            } else if m == Mode::Own {
                let c = self.alloca(&t, "arg");
                self.store(&c, &a, &t);
                self.part_moved(recv);
                self.temp(&c, &t);
                vals.push(format!("ptr {c}"));
            } else {
                vals.push(format!("ptr {a}"));
            }
        }
        for (a, (m, t)) in args.iter().zip(params) {
            vals.push(self.arg(a, *m, t)?);
        }
        self.emit_call(&name, &sig, vals, span)
    }

    /// What is lent as the slice `t`: a slice, an array, a `List`.
    fn slice_value(&mut self, e: &Spanned<Expr>, t: &Ty) -> R<String> {
        let v = self.arg(e, Mode::Read, t)?;
        Ok(v.trim_start_matches("{ ptr, i64 } ").to_string())
    }

    /// One argument of a call, as `type value`.
    fn arg(&mut self, a: &Spanned<Expr>, m: Mode, t: &Ty) -> R<String> {
        if let Ty::Slice(el) = t {
            // An array is lent as a slice of all its elements.
            let (v, vt) = match &a.0 {
                Expr::MutRef(p) => {
                    let (addr, pt) = self.place_addr(p)?;
                    let v = self.load(&addr, &pt);
                    (v, pt)
                }
                // The values of a literal take their type from the parameter.
                Expr::Array(_) | Expr::ArrayRepeat { .. } => self.expr_with(a, Some(Ty::Array(el.clone(), 0)))?,
                Expr::Match { .. } => self.expr_with(a, Some(t.clone()))?,
                _ => self.expr(a)?,
            };
            return match vt {
                Ty::Array(_, n) => {
                    let (s1, s2) = (self.tmp(), self.tmp());
                    self.emit(&format!("{s1} = insertvalue {{ ptr, i64 }} poison, ptr {v}, 0"));
                    self.emit(&format!("{s2} = insertvalue {{ ptr, i64 }} {s1}, i64 {n}, 1"));
                    Ok(format!("{{ ptr, i64 }} {s2}"))
                }
                Ty::Slice(_) => Ok(format!("{{ ptr, i64 }} {v}")),
                Ty::Struct(_) => {
                    // A `List` or another `impl Sliceable` is lent as a slice.
                    let (p, l, _) = self.view_of(v, vt, &a.1)?;
                    let (s1, s2) = (self.tmp(), self.tmp());
                    self.emit(&format!("{s1} = insertvalue {{ ptr, i64 }} poison, ptr {p}, 0"));
                    self.emit(&format!("{s2} = insertvalue {{ ptr, i64 }} {s1}, i64 {l}, 1"));
                    Ok(format!("{{ ptr, i64 }} {s2}"))
                }
                _ => self.fail(&a.1, "this argument"),
            };
        }
        if *t == Ty::Str {
            // A `String` is lent where a `string` is read.
            let hint = matches!(a.0, Expr::Match { .. }).then(|| Ty::Str);
            let (v, vt) = self.expr_with(a, hint)?;
            let Some(s) = self.as_str(&v, &vt) else { return self.fail(&a.1, "this argument") };
            return Ok(format!("{{ ptr, i64 }} {s}"));
        }
        if m == Mode::Mut {
            // `f(mut x)`: the address of the caller's value.
            // `f(mut c.at(0))`, `f(mut *b)`: where the borrow points.
            let (addr, _) = match &a.0 {
                Expr::MutRef(p) => self.place_addr(p)?,
                Expr::MutOf(_) => self.ret_addr(a)?,
                // A function written in place for `mut F action`.
                _ => self.addr_of(a)?,
            };
            return Ok(format!("ptr {addr}"));
        }
        let (v, _) = self.expr_with(a, Some(t.clone()))?;
        if t.is_mem() {
            if m == Mode::Own {
                // The function gets its own copy.
                let c = self.alloca(t, "arg");
                self.store(&c, &v, t);
                self.temp(&c, t);
                return Ok(format!("ptr {c}"));
            }
            return Ok(format!("ptr {v}"));
        }
        Ok(format!("{} {v}", self.ll(t)))
    }

    /// Calls the function `name`; `span` is the place of the call (for `#[trackCaller]`).
    fn emit_call(&mut self, name: &str, sig: &Sig, mut vals: Vec<String>, span: &Span) -> R<(String, Ty)> {
        if let Some(c) = self.ctx.c_fns.get(name).cloned() {
            let req = format!("{name}{}", crate::checker::REQ_FN);
            if let Some(check) = self.ctx.fns.get(&req).cloned().filter(|_| !self.info.is_proven(name, span)) {
                self.emit_call(&req, &check, vals.clone(), span)?;
            }
            // A C function: its own name, and small integers / `bool` widened as C does.
            let attr = |t: &Ty| match t {
                Ty::Bool | Ty::Int(8 | 16, Sg::U) => " zeroext",
                Ty::Int(8 | 16, Sg::I) => " signext",
                _ => "",
            };
            // `string` (only in the standard library's runtime functions) is passed as two
            // C arguments: `const char *p, int64_t n`.
            let ps: Vec<String> = sig
                .params
                .iter()
                .map(|(_, t)| if *t == Ty::Str { "ptr, i64".to_string() } else { format!("{}{}", self.ll(t), attr(t)) })
                .collect();
            let ret = match &sig.ret {
                Ty::Void => "void".to_string(),
                t => format!("{}{}", attr(t).trim_start(), if attr(t).is_empty() { self.ll(t) } else { format!(" {}", self.ll(t)) }),
            };
            let dots = if self.ctx.c_variadic.contains(name) { if ps.is_empty() { "..." } else { ", ..." } } else { "" };
            self.externs.insert(format!("C:{c}"), format!("declare {ret} @\"{c}\"({}{dots})", ps.join(", ")));
            let mut split = Vec::new();
            for (v, (_, t)) in vals.into_iter().zip(&sig.params) {
                if *t == Ty::Str {
                    let val = v.strip_prefix("{ ptr, i64 } ").unwrap_or(&v).to_string();
                    let (p, n) = (self.tmp(), self.tmp());
                    self.emit(&format!("{p} = extractvalue {{ ptr, i64 }} {val}, 0"));
                    self.emit(&format!("{n} = extractvalue {{ ptr, i64 }} {val}, 1"));
                    split.push(format!("ptr {p}, i64 {n}"));
                } else if attr(t).is_empty() {
                    split.push(v);
                } else {
                    split.push(v.replacen(' ', &format!("{} ", attr(t)), 1));
                }
            }
            let mut vals = split;
            let callee = match self.c_extra.take() {
                // `printf(...)`: the call names the function's type with `...`.
                Some(extra) => {
                    vals.extend(extra);
                    let fixed: Vec<String> = ps.iter().map(|p| p.replace(" zeroext", "").replace(" signext", "")).collect();
                    let ret_ty = match &sig.ret {
                        Ty::Void => "void".to_string(),
                        t => self.ll(t),
                    };
                    let attrs = ret.strip_suffix(&ret_ty).unwrap_or("");
                    let dots = if fixed.is_empty() { "...".to_string() } else { format!("{}, ...", fixed.join(", ")) };
                    format!("{attrs}{ret_ty} ({dots})")
                }
                None => ret.clone(),
            };
            let call = format!("call {callee} @\"{c}\"({})", vals.join(", "));
            if sig.ret == Ty::Void {
                self.emit(&call);
                return Ok(("0".into(), Ty::Void));
            }
            let r = self.tmp();
            self.emit(&format!("{r} = {call}"));
            return Ok((r, sig.ret.clone()));
        }
        self.declare_fn(name, sig);
        if let Some(own) = &sig.track {
            // (Code made by the compiler has no place in the program.)
            if sig.req_only && self.info.is_proven(name, span) {
                vals.push("ptr null".to_string());
            } else {
                let at = self.at(if span.end == 0 { own } else { span });
                vals.push(format!("ptr {at}"));
            }
        }
        let (v, _) = self.emit_call_to(&symbol(name), sig, vals)?;
        Ok((v, self.lent_sig(sig.clone(), span).ret))
    }

    /// Declares a function of another module (or an instance made elsewhere) before it is used.
    fn declare_fn(&mut self, name: &str, sig: &Sig) {
        if !self.local_fn(name) {
            self.externs.insert(name.to_string(), format!("declare {}", sig.decl(self.ctx, name)));
        }
    }

    /// A named function as a value. A `#[trackCaller]` function takes one more
    /// argument, which a call through a value does not give: a small function in
    /// between reports the function itself, like in Rust.
    fn fn_value(&mut self, name: &str, sig: &Sig) -> String {
        self.declare_fn(name, sig);
        let Some(own) = &sig.track else { return symbol(name) };
        let value = format!("{name}#value");
        let loc = self.loc(own);
        let at = self.st.string(&loc);
        let mut ps: Vec<String> = Vec::new();
        if sig.how == Ret::Sret {
            ps.push("ptr".into());
        }
        ps.extend(sig.params.iter().map(|(m, t)| Sig::param_ll(self.ctx, *m, t)));
        let decl: Vec<String> = ps.iter().enumerate().map(|(i, t)| format!("{t} %{i}")).collect();
        let args: Vec<String> = decl.iter().cloned().chain([format!("ptr {at}")]).collect();
        let ret = sig.ret_ll(self.ctx);
        let call = format!("call {ret} {}({})", symbol(name), args.join(", "));
        let body = if ret == "void" { format!("  {call}\n  ret void") } else { format!("  %r = {call}\n  ret {ret} %r") };
        self.st.values.insert(value.clone(), format!("define internal {ret} {}({}) {{\nentry:\n{body}\n}}\n\n", symbol(&value), decl.join(", ")));
        symbol(&value)
    }

    /// The type of a function as a value.
    fn fn_ty(sig: &Sig) -> Ty {
        Ty::Func(sig.params.clone(), Box::new(sig.ret.clone()), sig.how, sig.c)
    }

    /// Calls `target` (`@"fl.f"` or a function value).
    fn emit_call_to(&mut self, target: &str, sig: &Sig, mut vals: Vec<String>) -> R<(String, Ty)> {
        if sig.c {
            // `i1 %x` -> `i1 zeroext %x`, as the C function expects.
            for (v, (_, t)) in vals.iter_mut().zip(&sig.params) {
                if !c_attr(t).is_empty() {
                    *v = v.replacen(' ', &format!("{} ", c_attr(t)), 1);
                }
            }
        }
        let mut out = None;
        if sig.how == Ret::Sret {
            let a = self.alloca(&sig.ret, "res");
            vals.insert(0, format!("ptr {a}"));
            out = Some(a);
        }
        // From here on the values given away belong to the function called.
        let first = vals.len().saturating_sub(sig.params.len() + sig.track.is_some() as usize);
        for (v, (m, t)) in vals[first..].iter().zip(&sig.params) {
            if let (Mode::Own, true, Some(addr)) = (m, t.is_mem(), v.strip_prefix("ptr ")) {
                self.claim(addr, t);
            }
        }
        let call = format!("call {} {target}({})", sig.ret_ll(self.ctx), vals.join(", "));
        // A panic never leaves an `extern "C"` function.
        let emit = if sig.c { Self::emit } else { Self::emit_unwinding };
        match sig.how {
            Ret::Sret => {
                emit(self, &call);
                let a = out.unwrap();
                self.temp(&a, &sig.ret);
                Ok((a, sig.ret.clone()))
            }
            _ if sig.ret == Ty::Void => {
                emit(self, &call);
                Ok(("0".into(), Ty::Void))
            }
            _ => {
                let r = self.tmp();
                emit(self, &format!("{r} = {call}"));
                if sig.how == Ret::Borrow && !sig.ret.is_mem() && !std::mem::take(&mut self.want_addr) {
                    // `mut i32 fn` used as a value: the number is read.
                    return Ok((self.load(&r, &sig.ret), sig.ret.clone()));
                }
                Ok((r, sig.ret.clone()))
            }
        }
    }

    /// The address a `mut i32 fn` returns: of the place after `return mut`.
    fn ret_addr(&mut self, e: &Spanned<Expr>) -> R<(String, Ty)> {
        match &e.0 {
            Expr::MutRef(p) => self.place_addr(p),
            Expr::MutOf(inner) | Expr::Own(inner) => self.ret_addr(inner),
            Expr::Call(..) | Expr::MethodCall { .. } => {
                self.want_addr = true;
                let r = self.expr(e);
                self.want_addr = false;
                r
            }
            _ => self.addr_of(e),
        }
    }

    fn local_fn(&self, name: &str) -> bool {
        if name.ends_with('>') {
            // Instances of generic code are made in every module that uses them.
            return true;
        }
        // Functions of the main file have plain names (methods `Type::name`),
        // others `module::name` / `module::Type::name`.
        if let Some(&m) = self.ctx.builtin_impls.get(name) {
            return m == self.module;
        }
        let module = &self.project.files[self.module].module;
        // An indexer's name holds its key type: `Row::index[std::core::Range]`.
        let head = &name[..name.find('[').unwrap_or(name.len())];
        let item = match head.rsplit_once("::") {
            Some((owner, _)) if self.ctx.has_struct(owner) || self.ctx.enums.contains_key(owner) => owner,
            _ => name,
        };
        match item.rsplit_once("::") {
            Some((m, _)) => m == module,
            None => module.is_empty(),
        }
    }

    fn binary(&mut self, a: &Spanned<Expr>, op: BinOp, b: &Spanned<Expr>, span: &Span) -> R<(String, Ty)> {
        if matches!(op, BinOp::And | BinOp::Or) {
            let x = self.cond(a)?;
            let from_a = self.cur.clone();
            let (rhs, end) = (self.new_label("rhs"), self.new_label("logic"));
            if op == BinOp::And {
                self.term(&format!("br i1 {x}, label %{rhs}, label %{end}"));
            } else {
                self.term(&format!("br i1 {x}, label %{end}, label %{rhs}"));
            }
            self.start(&rhs);
            let y = self.cond(b)?;
            let from_b = self.cur.clone();
            self.br(&end);
            self.start(&end);
            let r = self.tmp();
            let short = if op == BinOp::And { "false" } else { "true" };
            self.emit(&format!("{r} = phi i1 [ {short}, %{from_a} ], [ {y}, %{from_b} ]"));
            return Ok((r, Ty::Bool));
        }
        let (mut x, mut t) = self.expr(a)?;
        let (mut y, mut yt) = self.expr_with(b, Some(t.clone()))?;
        if matches!(op, BinOp::Eq | BinOp::Ne) && matches!((&t, &yt), (Ty::Slice(_), Ty::Array(..)) | (Ty::Array(..), Ty::Slice(_))) {
            // A slice and an array: two slices.
            for (v, vt) in [(&mut x, &mut t), (&mut y, &mut yt)] {
                if let Ty::Array(e, n) = vt.clone() {
                    let (p, s) = (self.tmp(), self.tmp());
                    self.emit(&format!("{p} = insertvalue {{ ptr, i64 }} undef, ptr {v}, 0"));
                    self.emit(&format!("{s} = insertvalue {{ ptr, i64 }} {p}, i64 {n}, 1"));
                    *v = s;
                    *vt = Ty::Slice(e);
                }
            }
        }
        if let (BinOp::Shl | BinOp::Shr, Ty::Int(bits, signed)) = (op, &t) {
            // `x << n`: `n` from 0 to bits - 1 (any integer type), else the program stops.
            let (bits, signed) = (*bits, *signed);
            let wide = Ty::Int(128, Sg::U);
            let n = self.cast(&y, &yt, &wide);
            let bad = self.tmp();
            self.emit(&format!("{bad} = icmp uge i128 {n}, {bits}"));
            self.panic_if(&bad, &format!("shift by too many bits: `{}` has only {bits} bits", mangle(&t)), span);
            let n = self.cast(&n, &wide, &t);
            let ll = self.ll(&t);
            let r = self.tmp();
            let i = if op == BinOp::Shl { "shl" } else if signed.signed() { "ashr" } else { "lshr" };
            self.emit(&format!("{r} = {i} {ll} {x}, {n}"));
            return Ok((r, t));
        }
        if matches!(op, BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor) && matches!(t, Ty::Int(..) | Ty::Bool) {
            let ll = self.ll(&t);
            let r = self.tmp();
            let i = match op {
                BinOp::BitAnd => "and",
                BinOp::BitOr => "or",
                _ => "xor",
            };
            self.emit(&format!("{r} = {i} {ll} {x}, {y}"));
            return Ok((r, t));
        }
        if self.is_text(&t) && self.is_text(&yt) {
            let (a, b) = ((x, t), (y, yt));
            if op == BinOp::Add {
                return Ok(self.concat(a, b));
            }
            let c = self.text_cmp(&a, &b);
            let cmp = match op {
                BinOp::Eq => "eq",
                BinOp::Ne => "ne",
                BinOp::Lt => "slt",
                BinOp::Gt => "sgt",
                BinOp::Le => "sle",
                BinOp::Ge => "sge",
                _ => return self.fail(span, "this operator on texts"),
            };
            let r = self.tmp();
            self.emit(&format!("{r} = icmp {cmp} i32 {c}, 0"));
            return Ok((r, Ty::Bool));
        }
        if let Ty::Ptr(el) = &t {
            let r = self.tmp();
            match op {
                BinOp::Add | BinOp::Sub => {
                    // `p + n`: `n` elements further.
                    let mut n = self.cast(&y, &yt, &I64);
                    if op == BinOp::Sub {
                        let m = self.tmp();
                        self.emit(&format!("{m} = sub i64 0, {n}"));
                        n = m;
                    }
                    let ell = self.ll(el);
                    self.emit(&format!("{r} = getelementptr {ell}, ptr {x}, i64 {n}"));
                    return Ok((r, t));
                }
                BinOp::Eq | BinOp::Ne => {
                    self.emit(&format!("{r} = icmp {} ptr {x}, {y}", if op == BinOp::Eq { "eq" } else { "ne" }));
                    return Ok((r, Ty::Bool));
                }
                _ => return self.fail(span, "this operator on pointers"),
            }
        }
        if matches!(op, BinOp::Eq | BinOp::Ne) && (t.is_mem() || matches!(t, Ty::Slice(_))) {
            let r = self.eq_value(&x, &y, &t, span)?;
            if op == BinOp::Eq {
                return Ok((r, Ty::Bool));
            }
            let out = self.tmp();
            self.emit(&format!("{out} = xor i1 {r}, true"));
            return Ok((out, Ty::Bool));
        }
        if matches!(t, Ty::Struct(_)) || matches!(&t, Ty::Enum(..) | Ty::Tuple(_) | Ty::Array(..) | Ty::Slice(_) if self.method_target(&t, "compare").is_some()) {
            // `Equatable` / `Comparable` written for the type.
            let method = if matches!(op, BinOp::Eq | BinOp::Ne) { "equals" } else { "compare" };
            let Some((key, env)) = self.method_target(&t, method) else { return self.fail(span, "this operator on these values") };
            let Some((name, sig)) = self.resolve(&key, env) else { return self.fail(span, "this operator on these values") };
            let how = if matches!(t, Ty::Slice(_)) { "{ ptr, i64 }" } else { "ptr" };
            let (r, _) = self.emit_call(&name, &sig, vec![format!("{how} {x}"), format!("{how} {y}")], span)?;
            let out = self.tmp();
            let line = match op {
                BinOp::Eq => return Ok((r, Ty::Bool)),
                BinOp::Ne => format!("{out} = xor i1 {r}, true"),
                _ => {
                    let c = match op {
                        BinOp::Lt => "slt",
                        BinOp::Gt => "sgt",
                        BinOp::Le => "sle",
                        _ => "sge",
                    };
                    format!("{out} = icmp {c} i32 {r}, 0")
                }
            };
            self.emit(&line);
            return Ok((out, Ty::Bool));
        }
        if let Ty::Enum(n, _) = &t {
            if self.ctx.has_data(n) || !matches!(op, BinOp::Eq | BinOp::Ne) {
                return self.fail(span, "this operator on these values");
            }
            let (tx, tt) = self.load_tag(&x, &t);
            let (ty_, _) = self.load_tag(&y, &t);
            let r = self.tmp();
            let ll = self.ll(&tt);
            self.emit(&format!("{r} = icmp {} {ll} {tx}, {ty_}", if op == BinOp::Eq { "eq" } else { "ne" }));
            return Ok((r, Ty::Bool));
        }
        let ll = self.ll(&t);
        let r = self.tmp();
        let cmp = |signed: bool| match op {
            BinOp::Eq => "eq",
            BinOp::Ne => "ne",
            BinOp::Lt => if signed { "slt" } else { "ult" },
            BinOp::Gt => if signed { "sgt" } else { "ugt" },
            BinOp::Le => if signed { "sle" } else { "ule" },
            _ => if signed { "sge" } else { "uge" },
        };
        let is_cmp = matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge);
        match t {
            Ty::Int(_, signed) if is_cmp => {
                self.emit(&format!("{r} = icmp {} {ll} {x}, {y}", cmp(signed.signed())));
                Ok((r, Ty::Bool))
            }
            Ty::Bool if is_cmp => {
                self.emit(&format!("{r} = icmp {} i1 {x}, {y}", cmp(false)));
                Ok((r, Ty::Bool))
            }
            Ty::Char if is_cmp => {
                self.emit(&format!("{r} = icmp {} i32 {x}, {y}", cmp(false)));
                Ok((r, Ty::Bool))
            }
            Ty::Int(..) => Ok((self.checked(op, &x, &y, &t, span), t)),
            Ty::F32 | Ty::F64 => {
                if is_cmp {
                    let c = match op {
                        BinOp::Eq => "oeq",
                        BinOp::Ne => "une",
                        BinOp::Lt => "olt",
                        BinOp::Gt => "ogt",
                        BinOp::Le => "ole",
                        _ => "oge",
                    };
                    self.emit(&format!("{r} = fcmp {c} {ll} {x}, {y}"));
                    return Ok((r, Ty::Bool));
                }
                let i = match op {
                    BinOp::Add => "fadd",
                    BinOp::Sub => "fsub",
                    BinOp::Mul => "fmul",
                    BinOp::Div => "fdiv",
                    _ => "frem",
                };
                self.emit(&format!("{r} = {i} {ll} {x}, {y}"));
                Ok((r, t))
            }
            _ => self.fail(span, "this operator on these values"),
        }
    }

    /// `x + 1` / `x - 1` for `++`/`--` (integers are checked, pointers move by one element).
    fn step(&mut self, v: &str, t: &Ty, increment: bool, span: &Span) -> String {
        if let Ty::Ptr(el) = t {
            let r = self.tmp();
            let ell = self.ll(el);
            self.emit(&format!("{r} = getelementptr {ell}, ptr {v}, i64 {}", if increment { 1 } else { -1 }));
            return r;
        }
        self.checked(if increment { BinOp::Add } else { BinOp::Sub }, v, "1", t, span)
    }

    /// Integer `+ - * / %` that stops the program on overflow and division by zero.
    fn checked(&mut self, op: BinOp, x: &str, y: &str, t: &Ty, span: &Span) -> String {
        let Ty::Int(bits, signed) = *t else { unreachable!() };
        let ll = self.ll(t);
        let sg = if signed.signed() { "s" } else { "u" };
        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul => {
                let name = match op {
                    BinOp::Add => "add",
                    BinOp::Sub => "sub",
                    _ => "mul",
                };
                let f = format!("@llvm.{sg}{name}.with.overflow.{ll}");
                self.st.decls.insert(format!("declare {{{ll}, i1}} {f}({ll}, {ll})"));
                let pair = self.tmp();
                self.emit(&format!("{pair} = call {{{ll}, i1}} {f}({ll} {x}, {ll} {y})"));
                let v = self.tmp();
                let o = self.tmp();
                self.emit(&format!("{v} = extractvalue {{{ll}, i1}} {pair}, 0"));
                self.emit(&format!("{o} = extractvalue {{{ll}, i1}} {pair}, 1"));
                self.panic_if(&o, &format!("integer overflow: the result does not fit into {}", mangle(t)), span);
                v
            }
            _ => {
                let z = self.tmp();
                self.emit(&format!("{z} = icmp eq {ll} {y}, 0"));
                self.panic_if(&z, "division by zero", span);
                if signed.signed() {
                    // MIN / -1 does not fit.
                    let min = Self::int_const(1u128 << (bits - 1), bits);
                    let (a, b, c) = (self.tmp(), self.tmp(), self.tmp());
                    self.emit(&format!("{a} = icmp eq {ll} {x}, {min}"));
                    self.emit(&format!("{b} = icmp eq {ll} {y}, -1"));
                    self.emit(&format!("{c} = and i1 {a}, {b}"));
                    self.panic_if(&c, &format!("integer overflow: the result does not fit into {}", mangle(t)), span);
                }
                let r = self.tmp();
                if bits == 128 {
                    let f = self.wide(if signed.signed() { "sdivrem128" } else { "udivrem128" });
                    let pair = self.tmp();
                    self.emit(&format!("{pair} = call {{i128, i128}} {f}(i128 {x}, i128 {y})"));
                    self.emit(&format!("{r} = extractvalue {{i128, i128}} {pair}, {}", (op != BinOp::Div) as i32));
                    return r;
                }
                let i = if op == BinOp::Div { "div" } else { "rem" };
                self.emit(&format!("{r} = {sg}{i} {ll} {x}, {y}"));
                r
            }
        }
    }

    /// The upper and the lower 64 bits of an integer widened to 128 bits.
    fn halves(&mut self, v: &str, t: &Ty) -> (String, String) {
        let Ty::Int(_, signed) = *t else { unreachable!() };
        let x = self.cast(v, t, &Ty::Int(128, signed));
        let (up, hi, lo) = (self.tmp(), self.tmp(), self.tmp());
        self.emit(&format!("{up} = lshr i128 {x}, 64"));
        self.emit(&format!("{hi} = trunc i128 {up} to i64"));
        self.emit(&format!("{lo} = trunc i128 {x} to i64"));
        (hi, lo)
    }

    /// A helper function of `WIDE` (division and conversions of 128-bit numbers),
    /// put into this module with those it needs.
    fn wide(&mut self, name: &str) -> String {
        for (n, needs, text) in WIDE {
            if *n == name {
                needs.iter().for_each(|d| {
                    match d.strip_prefix("declare ") {
                        Some(_) => drop(self.st.decls.insert(d.to_string())),
                        None => drop(self.wide(d)),
                    }
                });
                self.st.values.insert(format!("flint.{n}"), format!("{}\n\n", text.trim()));
            }
        }
        format!("@flint.{name}")
    }

    /// C#-style casts with Rust semantics: ints wrap, floats saturate (NaN → 0).
    fn cast(&mut self, v: &str, from: &Ty, to: &Ty) -> String {
        if from == to {
            return v.to_string();
        }
        let r = self.tmp();
        let (fl, tl) = (self.ll(from), self.ll(to));
        let line = match (from, to) {
            (Ty::Int(a, s), Ty::Int(b, _)) => {
                if a == b {
                    return v.to_string();
                } else if a > b {
                    format!("{r} = trunc {fl} {v} to {tl}")
                } else if s.signed() {
                    format!("{r} = sext {fl} {v} to {tl}")
                } else {
                    format!("{r} = zext {fl} {v} to {tl}")
                }
            }
            (Ty::Bool, Ty::Int(..)) => format!("{r} = zext i1 {v} to {tl}"),
            // `(u8)c` wraps like an integer of 32 bits; `(char)b` from a byte.
            (Ty::Char, Ty::Int(b, _)) if *b == 32 => return v.to_string(),
            (Ty::Char, Ty::Int(b, _)) if *b < 32 => format!("{r} = trunc i32 {v} to {tl}"),
            (Ty::Char, Ty::Int(..)) => format!("{r} = zext i32 {v} to {tl}"),
            (Ty::Int(..), Ty::Char) => format!("{r} = zext {fl} {v} to i32"),
            // `(usize)p` – the address of a pointer.
            (Ty::Ptr(_), Ty::Int(..)) => format!("{r} = ptrtoint ptr {v} to {tl}"),
            // (Not every system has the library functions LLVM would call for these.)
            (Ty::Int(128, s), Ty::F32 | Ty::F64) => {
                let f = self.wide(match (s.signed(), to == &Ty::F32) {
                    (true, true) => "i128tof32",
                    (true, false) => "i128tof64",
                    (false, true) => "u128tof32",
                    (false, false) => "u128tof64",
                });
                format!("{r} = call {tl} {f}(i128 {v})")
            }
            (Ty::F32 | Ty::F64, Ty::Int(128, s)) => {
                let x = self.cast(v, from, &Ty::F64);
                let f = self.wide(if s.signed() { "f64toi128" } else { "f64tou128" });
                format!("{r} = call i128 {f}(double {x})")
            }
            (Ty::Int(_, s), Ty::F32 | Ty::F64) => format!("{r} = {}itofp {fl} {v} to {tl}", if s.signed() { "s" } else { "u" }),
            (Ty::F32, Ty::F64) => format!("{r} = fpext float {v} to double"),
            (Ty::F64, Ty::F32) => format!("{r} = fptrunc double {v} to float"),
            (Ty::F32 | Ty::F64, Ty::Int(_, s)) => {
                let suf = if *from == Ty::F32 { "f32" } else { "f64" };
                let f = format!("@llvm.fpto{}i.sat.{tl}.{suf}", if s.signed() { "s" } else { "u" });
                self.st.decls.insert(format!("declare {tl} {f}({fl})"));
                format!("{r} = call {tl} {f}({fl} {v})")
            }
            _ => return v.to_string(),
        };
        self.emit(&line);
        r
    }
}

/// Functions for 128-bit numbers that LLVM would take from a library of the C
/// compiler, which is not there on every system (Windows, bare metal): the name,
/// what it needs (another one or a declaration) and its LLVM IR.
const WIDE: &[(&str, &[&str], &str)] = &[
    (
        "udivrem128",
        &["declare i128 @llvm.ctlz.i128(i128, i1)"],
        "
define internal {i128, i128} @flint.udivrem128(i128 %n, i128 %d) {
entry:
  %lt = icmp ult i128 %n, %d
  br i1 %lt, label %small, label %big
small:
  %s = insertvalue {i128, i128} zeroinitializer, i128 %n, 1
  ret {i128, i128} %s
big:
  %nh = lshr i128 %n, 64
  %fits = icmp eq i128 %nh, 0
  br i1 %fits, label %fast, label %slow
fast:
  %n6 = trunc i128 %n to i64
  %d6 = trunc i128 %d to i64
  %q6 = udiv i64 %n6, %d6
  %r6 = urem i64 %n6, %d6
  %qf = zext i64 %q6 to i128
  %rf = zext i64 %r6 to i128
  %f0 = insertvalue {i128, i128} undef, i128 %qf, 0
  %f1 = insertvalue {i128, i128} %f0, i128 %rf, 1
  ret {i128, i128} %f1
slow:
  %zn = call i128 @llvm.ctlz.i128(i128 %n, i1 false)
  %zd = call i128 @llvm.ctlz.i128(i128 %d, i1 false)
  %sh = sub i128 %zd, %zn
  %d0 = shl i128 %d, %sh
  br label %loop
loop:
  %i = phi i128 [ %sh, %slow ], [ %i1, %loop ]
  %dd = phi i128 [ %d0, %slow ], [ %dd1, %loop ]
  %r = phi i128 [ %n, %slow ], [ %r1, %loop ]
  %q = phi i128 [ 0, %slow ], [ %q1, %loop ]
  %q2 = shl i128 %q, 1
  %ge = icmp uge i128 %r, %dd
  %less = sub i128 %r, %dd
  %r1 = select i1 %ge, i128 %less, i128 %r
  %bit = zext i1 %ge to i128
  %q1 = or i128 %q2, %bit
  %dd1 = lshr i128 %dd, 1
  %i1 = sub i128 %i, 1
  %done = icmp eq i128 %i, 0
  br i1 %done, label %out, label %loop
out:
  %o0 = insertvalue {i128, i128} undef, i128 %q1, 0
  %o1 = insertvalue {i128, i128} %o0, i128 %r1, 1
  ret {i128, i128} %o1
}",
    ),
    (
        "sdivrem128",
        &["udivrem128"],
        "
define internal {i128, i128} @flint.sdivrem128(i128 %n, i128 %d) {
entry:
  %nn = icmp slt i128 %n, 0
  %dn = icmp slt i128 %d, 0
  %nm = sub i128 0, %n
  %dm = sub i128 0, %d
  %na = select i1 %nn, i128 %nm, i128 %n
  %da = select i1 %dn, i128 %dm, i128 %d
  %p = call {i128, i128} @flint.udivrem128(i128 %na, i128 %da)
  %q = extractvalue {i128, i128} %p, 0
  %r = extractvalue {i128, i128} %p, 1
  %qm = sub i128 0, %q
  %rm = sub i128 0, %r
  %x = xor i1 %nn, %dn
  %qs = select i1 %x, i128 %qm, i128 %q
  %rs = select i1 %nn, i128 %rm, i128 %r
  %o0 = insertvalue {i128, i128} undef, i128 %qs, 0
  %o1 = insertvalue {i128, i128} %o0, i128 %rs, 1
  ret {i128, i128} %o1
}",
    ),
    (
        "top64",
        &["declare i128 @llvm.ctlz.i128(i128, i1)"],
        "
; The upper 64 bits of a number from 2^64 up (the last one also says whether
; anything was cut off, so that rounding is right) and how many bits were cut off.
define internal {i64, i64} @flint.top64(i128 %v) {
entry:
  %z = call i128 @llvm.ctlz.i128(i128 %v, i1 false)
  %sh = sub i128 64, %z
  %m = lshr i128 %v, %sh
  %back = shl i128 %m, %sh
  %lost = icmp ne i128 %back, %v
  %l = zext i1 %lost to i64
  %m6 = trunc i128 %m to i64
  %mm = or i64 %m6, %l
  %s6 = trunc i128 %sh to i64
  %o0 = insertvalue {i64, i64} undef, i64 %mm, 0
  %o1 = insertvalue {i64, i64} %o0, i64 %s6, 1
  ret {i64, i64} %o1
}",
    ),
    (
        "u128tof64",
        &["top64"],
        "
define internal double @flint.u128tof64(i128 %v) {
entry:
  %c = icmp ult i128 %v, 18446744073709551616
  br i1 %c, label %small, label %big
small:
  %v6 = trunc i128 %v to i64
  %s = uitofp i64 %v6 to double
  ret double %s
big:
  %p = call {i64, i64} @flint.top64(i128 %v)
  %m = extractvalue {i64, i64} %p, 0
  %sh = extractvalue {i64, i64} %p, 1
  %f = uitofp i64 %m to double
  %e = add i64 %sh, 1023
  %b = shl i64 %e, 52
  %k = bitcast i64 %b to double
  %r = fmul double %f, %k
  ret double %r
}",
    ),
    (
        "u128tof32",
        &["top64"],
        "
define internal float @flint.u128tof32(i128 %v) {
entry:
  %c = icmp ult i128 %v, 18446744073709551616
  br i1 %c, label %small, label %big
small:
  %v6 = trunc i128 %v to i64
  %s = uitofp i64 %v6 to float
  ret float %s
big:
  %p = call {i64, i64} @flint.top64(i128 %v)
  %m = extractvalue {i64, i64} %p, 0
  %sh = extractvalue {i64, i64} %p, 1
  %f = uitofp i64 %m to float
  %s3 = trunc i64 %sh to i32
  %e = add i32 %s3, 127
  %b = shl i32 %e, 23
  %k = bitcast i32 %b to float
  %r = fmul float %f, %k
  ret float %r
}",
    ),
    (
        "i128tof64",
        &["u128tof64"],
        "
define internal double @flint.i128tof64(i128 %v) {
entry:
  %neg = icmp slt i128 %v, 0
  %m = sub i128 0, %v
  %a = select i1 %neg, i128 %m, i128 %v
  %f = call double @flint.u128tof64(i128 %a)
  %n = fneg double %f
  %r = select i1 %neg, double %n, double %f
  ret double %r
}",
    ),
    (
        "i128tof32",
        &["u128tof32"],
        "
define internal float @flint.i128tof32(i128 %v) {
entry:
  %neg = icmp slt i128 %v, 0
  %m = sub i128 0, %v
  %a = select i1 %neg, i128 %m, i128 %v
  %f = call float @flint.u128tof32(i128 %a)
  %n = fneg float %f
  %r = select i1 %neg, float %n, float %f
  ret float %r
}",
    ),
    (
        "f64tou128",
        &[],
        "
define internal i128 @flint.f64tou128(double %x) {
entry:
  %one = fcmp oge double %x, 1.0
  br i1 %one, label %some, label %zero
zero:
  ret i128 0
some:
  %over = fcmp oge double %x, 0x47F0000000000000
  br i1 %over, label %max, label %fits
max:
  ret i128 -1
fits:
  %b = bitcast double %x to i64
  %e = lshr i64 %b, 52
  %f = and i64 %b, 4503599627370495
  %m = or i64 %f, 4503599627370496
  %w = zext i64 %m to i128
  %left = icmp uge i64 %e, 1075
  br i1 %left, label %up, label %down
up:
  %u = sub i64 %e, 1075
  %uw = zext i64 %u to i128
  %ur = shl i128 %w, %uw
  ret i128 %ur
down:
  %d = sub i64 1075, %e
  %dw = zext i64 %d to i128
  %dr = lshr i128 %w, %dw
  ret i128 %dr
}",
    ),
    (
        "f64toi128",
        &["f64tou128"],
        "
define internal i128 @flint.f64toi128(double %x) {
entry:
  %neg = fcmp olt double %x, 0.0
  %m = fneg double %x
  %a = select i1 %neg, double %m, double %x
  %over = fcmp oge double %a, 0x47E0000000000000
  br i1 %over, label %max, label %fits
max:
  %l = select i1 %neg, i128 -170141183460469231731687303715884105728, i128 170141183460469231731687303715884105727
  ret i128 %l
fits:
  %u = call i128 @flint.f64tou128(double %a)
  %n = sub i128 0, %u
  %r = select i1 %neg, i128 %n, i128 %u
  ret i128 %r
}",
    ),
];

/// Matches a written type with a real one and records what the type
/// parameters `params` stand for (`T[N]` with `i32[4]` gives `T` = `i32`, `N` = 4).
fn unify(ctx: &Ctx, te: &TypeExpr, t: &Ty, params: &[String], env: &mut Vec<(String, Ty)>) {
    let bind = |name: &str, t: Ty, env: &mut Vec<(String, Ty)>| {
        if params.iter().any(|p| p == name) && !env.iter().any(|(n, _)| n == name) {
            env.push((name.to_string(), t));
        }
    };
    match (te, t) {
        (TypeExpr::Named { name, .. }, _) => bind(name, t.clone(), env),
        (TypeExpr::Array { elem, len: Some(n), .. }, Ty::Array(e, k)) => {
            bind(&n.0, Ty::Num(*k as i128), env);
            unify(ctx, &elem.0, e, params, env);
        }
        (TypeExpr::Array { elem, len: None, .. }, Ty::Array(e, _) | Ty::Slice(e)) => unify(ctx, &elem.0, e, params, env),
        // What `impl Sliceable` lends as a slice (`f(list)` with a `T[]` parameter).
        (TypeExpr::Array { elem, len: None, .. }, Ty::Struct(_)) => {
            if let Some(e) = ctx.assoc_ty(t, "std::core::Sliceable", "Item", None) {
                unify(ctx, &elem.0, &e, params, env);
            }
        }
        (TypeExpr::Ptr { elem, .. }, Ty::Ptr(e)) => unify(ctx, &elem.0, e, params, env),
        // `&mut T p` given a struct, which is lent without a type of its own (`f(mut player)`).
        (TypeExpr::Ptr { elem, amp: true, .. }, _) => unify(ctx, &elem.0, t, params, env),
        (TypeExpr::Tuple { elems, .. }, Ty::Tuple(ts)) => {
            for (a, b) in elems.iter().zip(ts) {
                unify(ctx, &a.0, b, params, env);
            }
        }
        (TypeExpr::Func { params: ps, ret, .. }, Ty::Func(ts, r, ..)) => {
            for (p, (_, t)) in ps.iter().zip(ts) {
                unify(ctx, &p.1.0, t, params, env);
            }
            unify(ctx, &ret.0, r, params, env);
        }
        (TypeExpr::Generic { name, args, .. }, _) => {
            let targs: Vec<Ty> = match t {
                Ty::Struct(n) => match ctx.insts.borrow().get(n) {
                    Some((tpl, a)) if tpl == name => a.clone(),
                    _ => return,
                },
                Ty::Enum(n, a) if n == name => a.clone(),
                Ty::Result(a, b) if name == "Result" => vec![(**a).clone(), (**b).clone()],
                _ => return,
            };
            for (a, b) in args.iter().zip(&targs) {
                unify(ctx, &a.0, b, params, env);
            }
        }
        _ => {}
    }
}

/// `where F : own U Fn(T)`: the type parameters `F` does not have itself, from the
/// function or closure given for it.
fn bind_fn_bounds(ctx: &Ctx, wheres: &[WhereClause], params: &[String], env: &mut Vec<(String, Ty)>) {
    for w in wheres {
        for (tr, args) in w.traits.iter().zip(&w.trait_args) {
            let ([(sig @ TypeExpr::Func { .. }, _)], true) = (&args[..], fn_trait(&tr.0).is_some()) else { continue };
            let Some(t) = env.iter().find(|(n, _)| *n == w.param.0).map(|(_, t)| t.clone()) else { continue };
            if let Some(s) = ctx.sig_of(&t) {
                unify(ctx, sig, &Gen::fn_ty(&s), params, env);
            }
        }
        // `where I : Iterator<Item = T>`: `T` from the values `I` gives.
        for (tr, given) in w.traits.iter().zip(&w.assoc) {
            for ((name, _), te) in given {
                let Some(t) = env.iter().find(|(n, _)| *n == w.param.0).map(|(_, t)| t.clone()) else { continue };
                let mut all = vec![tr.0.clone()];
                let mut i = 0;
                while i < all.len() {
                    all.extend(ctx.trait_supers.get(&all[i]).cloned().unwrap_or_default());
                    i += 1;
                }
                if let Some(at) = all.iter().find_map(|tr| ctx.assoc_ty(&t, tr, name, None)) {
                    unify(ctx, &te.0, &at, params, env);
                }
            }
        }
    }
}

/// Whether a closure keeps the address of the variable, and not its value.
fn kept_by_address(t: &Ty, kept: Kept) -> bool {
    match kept {
        Kept::Borrow => true,
        // (a slice is a borrow itself)
        Kept::Lent(changes) => t.is_mem() || changes && !matches!(t, Ty::Slice(_) | Ty::Str),
        Kept::Copy | Kept::Moved => false,
    }
}

/// Every non-generic function of a module: plain functions and methods (`Type::name`).
fn module_fns<'p>(program: &'p Program, project: &Project, file: usize) -> Vec<(String, &'p Func, Option<Spanned<Mode>>, Option<TypeExpr>)> {
    let mut out = Vec::new();
    for f in program.funcs.iter().filter(|f| f.name.1.start < f.name.1.end && module_of(project, f.name.1.start) == file && f.generics.is_empty()) {
        out.push((f.name.0.clone(), f, None, None));
    }
    for imp in program.impls.iter().filter(|i| i.generics.is_empty()) {
        if imp.target.1.start >= imp.target.1.end || module_of(project, imp.target.1.start) != file {
            continue;
        }
        for m in imp.methods.iter().filter(|m| m.has_body && !m.is_extern && m.func.generics.is_empty()) {
            out.push((format!("{}::{}", imp.target.0, m.func.name.0), &m.func, m.receiver.clone(), Some(impl_target(imp))));
        }
    }
    out
}

/// `Self` in the methods of a type that is not generic.
fn self_env(ctx: &Ctx, owner: Option<&TypeExpr>) -> Vec<(String, Ty)> {
    owner.and_then(|o| ctx.ty_of(o)).map(|t| ("Self".to_string(), t)).into_iter().collect()
}

#[allow(clippy::too_many_arguments)]
fn new_gen<'a>(
    project: &'a Project,
    info: &'a Info,
    ctx: &'a Ctx,
    file: usize,
    st: &'a mut ModState,
    externs: &'a mut BTreeMap<String, String>,
    sig: &Sig,
    env: Vec<(String, Ty)>,
) -> Gen<'a> {
    Gen {
        c_extra: None,
        in_req: false,
        project,
        info,
        ctx,
        module: file,
        st,
        externs,
        errs: Vec::new(),
        allocas: String::new(),
        body: String::new(),
        n: 0,
        cur: "entry".into(),
        terminated: false,
        scopes: vec![HashMap::default()],
        loops: Vec::new(),
        arm_values: Vec::new(),
        no_value: false,
        owned: vec![Vec::new()],
        parts: HashMap::default(),
        temps: Vec::new(),
        dollars: Vec::new(),
        unaligned: HashSet::default(),
        sig: sig.clone(),
        hint: None,
        want_addr: false,
        env,
        pack: None,
        cleanups: Vec::new(),
        in_pad: false,
    }
}

/// A function made for a type: `#drop.T`, `#copy.T`, `#write.T`.
#[allow(clippy::too_many_arguments)]
fn emit_helper(
    project: &Project,
    info: &Info,
    ctx: &Ctx,
    file: usize,
    st: &mut ModState,
    externs: &mut BTreeMap<String, String>,
    name: &str,
    kind: &str,
    t: &Ty,
) -> (String, Vec<Diag>) {
    let sig = Sig { ret: Ty::Void, how: Ret::Value, params: Vec::new(), c: false, track: None, req_only: false };
    let mut g = new_gen(project, info, ctx, file, st, externs, &sig, Vec::new());
    let span: Span = 0..0;
    let params = match kind {
        "drop" => {
            let _ = g.drop_body("%p", t, &span);
            "ptr %p"
        }
        "copy" => {
            let _ = g.copy_body("%d", "%s", t, &span);
            "ptr %d, ptr %s"
        }
        "eq" => {
            if let Ok(r) = g.eq_body("%a", "%b", t, &span) {
                g.term(&format!("ret i1 {r}"));
            }
            g.term("ret i1 false");
            let ehf = g.finish_unwinding(false);
            let text = format!("define linkonce_odr i1 {}(ptr %a, ptr %b){ehf} {{\nentry:\n{}{}}}\n", symbol(name), g.allocas, g.body);
            return (text, g.errs);
        }
        _ => {
            let _ = g.write_body("%o", "%v", t, &span);
            "ptr %o, ptr %v"
        }
    };
    g.term("ret void");
    let ehf = g.finish_unwinding(false);
    let text = format!("define linkonce_odr void {}({params}){ehf} {{\nentry:\n{}{}}}\n", symbol(name), g.allocas, g.body);
    (text, g.errs)
}

/// LLVM IR of one function (`linkage` is `linkonce_odr ` for instances of generic code).
#[allow(clippy::too_many_arguments)]
fn emit_fn(
    project: &Project,
    info: &Info,
    ctx: &Ctx,
    file: usize,
    st: &mut ModState,
    externs: &mut BTreeMap<String, String>,
    name: &str,
    f: &Func,
    has_this: bool,
    sig: &Sig,
    env: Vec<(String, Ty)>,
    closure: Option<&str>,
    linkage: &str,
) -> (String, Vec<Diag>) {
    st.in_const = crate::assoc_consts::is_const_name(name);
    let mut g = new_gen(project, info, ctx, file, st, externs, sig, env);
    let mut params = Vec::new();
    if sig.how == Ret::Sret {
        params.push("ptr %ret".to_string());
    }
    if let Some(c) = closure {
        params.push("ptr %closure".to_string());
        g.enter_closure(c);
    }
    let mut names: Vec<String> = Vec::new();
    if has_this {
        names.push("this".into());
    }
    names.extend(f.params.iter().filter(|p| !p.pack).map(|p| p.name.0.clone()));
    if let Some(p) = f.params.last().filter(|p| p.pack) {
        let n = sig.params.len().saturating_sub(names.len());
        names.extend((0..n).map(|i| format!("{}#{i}", p.name.0)));
        g.pack = Some((p.name.0.clone(), pack_name(&p.ty.0).to_string(), n));
    }
    for (pname, (m, t)) in names.iter().zip(&sig.params) {
        let arg = format!("%a.{}", ll_name(pname));
        params.push(format!("{}{} {arg}", Sig::param_ll(ctx, *m, t), if sig.c { c_attr(t) } else { "" }));
        if t.is_mem() {
            // A memory value arrives as its address.
            let v = g.declare_mem(pname, t);
            let _ = writeln!(g.allocas, "  store ptr {arg}, ptr {}", v.slot);
            if let (Some(f), Mode::Own) = (&v.flag, m) {
                // The function owns this value: it is cleaned up when the function ends.
                let _ = writeln!(g.allocas, "  store i1 true, ptr {f}");
            }
        } else if *m == Mode::Mut && !matches!(t, Ty::Slice(_)) {
            // A `mut` parameter is the caller's variable itself.
            g.scopes[0].insert(pname.clone(), Var { slot: arg, t: t.clone(), by_ref: false, backing: None, flag: None });
        } else {
            let slot = g.declare(pname, t);
            if *t != Ty::Void {
                let ll = ctx.ll(t);
                let _ = writeln!(g.allocas, "  store {ll} {arg}, ptr {slot}");
            }
        }
    }
    if sig.track.is_some() {
        params.push("ptr %caller".to_string());
    }
    if f.intrinsic && name.starts_with("std::core::text") {
        g.text_intrinsic(name.rsplit("::").next().unwrap_or(name), &f.name.1);
    } else if f.intrinsic && f.name.0 == "std::heap::writerString" {
        // A `Writer` and a `String` have the same memory; the capacity is the length.
        let t = g.string_ty();
        g.copy_mem("%ret", "%a.w", &t);
        let l = g.load_field("%ret", 1);
        let c = g.heap_field("%ret", 2);
        g.emit(&format!("store i64 {l}, ptr {c}"));
        g.term("ret void");
    } else if f.intrinsic && (f.name.0.starts_with("std::fmt::") || f.name.0.starts_with("std::console::")) {
        let _ = g.fmt_intrinsic(f.name.0.rsplit("::").next().unwrap_or(""), &f.name.1);
    } else if f.intrinsic && f.name.0.starts_with("std::alloc::") {
        g.alloc_intrinsic(f.name.0.rsplit("::").next().unwrap_or(""), sig);
    } else if f.intrinsic && f.name.0 == "std::mem::sizeOf" {
        let size = g.env.iter().find(|(n, _)| n == "T").map(|(_, t)| g.size_of(t));
        g.term(&format!("ret i64 {}", size.unwrap_or("0".to_string())));
    } else if f.intrinsic && name.starts_with("std::ptr::") {
        g.ptr_intrinsic(f.name.0.rsplit("::").next().unwrap_or(""), sig);
    } else if f.intrinsic && f.name.0.starts_with("std::core::") && f.name.0.ends_with("WithOverflow") {
        let _ = g.overflow_intrinsic(f.name.0.trim_start_matches("std::core::"), sig, &f.name.1);
    } else if f.intrinsic && f.name.0 == "std::panic::tryCall" {
        g.rt("declare i1 @flint_catch(ptr, ptr, ptr) nounwind");
        g.emit("%r = call i1 @flint_catch(ptr %a.f, ptr %a.data, ptr %a.message)");
        g.term("ret i1 %r");
    } else {
        if !f.checks.is_empty() {
            // The caller did not prove `req`: it says where it is, and it is checked here.
            let (check, body) = (g.new_label("req"), g.new_label("proven"));
            if sig.track.is_some() {
                let c = g.tmp();
                g.emit(&format!("{c} = icmp eq ptr %caller, null"));
                g.term(&format!("br i1 {c}, label %{body}, label %{check}"));
            } else {
                g.br(&check);
            }
            g.start(&check);
            g.in_req = true;
            let _ = g.block(&f.checks);
            g.in_req = false;
            g.br(&body);
            g.start(&body);
        }
        let _ = g.block(&f.body);
    }
    g.drop_scopes_from(0);
    if !g.terminated {
        g.body.push_str(if sig.ret == Ty::Void {
            "  ret void\n"
        } else if name == "main" && sig.ret == I32 {
            "  ret i32 0\n"
        } else {
            "  unreachable\n"
        });
    }
    let ehf = g.finish_unwinding(sig.c);
    let text = format!("define {linkage}{} {}({}){ehf} {{\nentry:\n{}{}}}\n", sig.ret_ll(ctx), symbol(name), params.join(", "), g.allocas, g.body);
    (text, g.errs)
}

/// A function with its receiver and the type of its `impl`, as in `module_fns`.
type SmallFn<'p> = (&'p Func, Option<Spanned<Mode>>, Option<TypeExpr>);

/// Functions at most this long (bytes of source) are given to every module that calls them.
const SMALL_FN: usize = 500;

/// The small functions of `file` that the optimizer may put into the code of
/// other modules (like Rust, which does it across crates): their module still
/// has the real one, the others get a copy marked `available_externally`.
fn small_fns<'p>(program: &'p Program, project: &Project, file: usize) -> Vec<(String, SmallFn<'p>)> {
    let len = |f: &Func| match (f.body.first(), f.body.last()) {
        (Some(a), Some(b)) => b.1.end.saturating_sub(a.1.start),
        _ => 0,
    };
    module_fns(program, project, file)
        .into_iter()
        .filter(|(name, f, ..)| name != "main" && !f.c_abi && !f.export && f.section.is_none() && !f.panic_handler && len(f) <= SMALL_FN)
        .map(|(name, f, r, o)| (name, (f, r, o)))
        .collect()
}

/// LLVM IR of one module: its functions, the instances of generic code it
/// uses, and declarations of the functions of other modules it calls.
fn emit_module(program: &Program, project: &Project, info: &Info, ctx: &Ctx, file: usize, inline: &HashMap<String, SmallFn>, uses: &mut BTreeSet<ConstUse>) -> Result<String, Vec<Diag>> {
    let mut st = ModState { in_const: true, ..ModState::default() };
    let mut externs: BTreeMap<String, String> = BTreeMap::new();
    let mut body = String::new();
    let mut errs = Vec::new();
    // The globals of this module, and a function that gives them their values (run before `main`).
    let mut globals = String::new();
    // Exported items and items in a named section stay in the program even when
    // nothing in it uses them (C, a linker script or the chip may): `@llvm.used`.
    let mut used: Vec<String> = Vec::new();
    let mine: Vec<usize> = info.global_order.iter().copied().filter(|&i| ctx.globals.get(&program.globals[i].name.0).is_some_and(|g| g.1 == file)).collect();
    // Values known as data (numbers, structs, arrays, ...) go straight into the program
    // image; the rest is set by the module's init function. A program without the C
    // `main` of `flint build` (e.g. on a microcontroller) has only the data.
    let decls: HashMap<&str, &GlobalDecl> = program.globals.iter().map(|d| (d.name.0.as_str(), d)).collect();
    let mut data: HashMap<String, (String, String)> = HashMap::default();
    {
        let sig = Sig { ret: Ty::Void, how: Ret::Value, params: Vec::new(), c: false, track: None, req_only: false };
        let mut g = new_gen(project, info, ctx, file, &mut st, &mut externs, &sig, Vec::new());
        let stored = crate::modules::NO_STD.load(std::sync::atomic::Ordering::Relaxed);
        for &i in &mine {
            let decl = &program.globals[i];
            let (t, _) = &ctx.globals[&decl.name.0];
            if let Some(v) = decl.value.as_ref().and_then(|v| g.const_value(v, t, &decls, 0)) {
                data.insert(decl.name.0.clone(), v);
            } else if let Some(v) = (stored || decl.section.is_some()).then(|| g.computed(&decl.name.0, t)).flatten() {
                data.insert(decl.name.0.clone(), v);
            } else if stored {
                errs.push(unsupported(decl.value.as_ref().map(|v| v.1.clone()).unwrap_or(decl.name.1.clone()), "in a `#![noStd]` program (no code runs before the entry point), this value of a static (it must be stored as data)"));
            } else if decl.section.is_some() {
                errs.push(unsupported(decl.value.as_ref().map(|v| v.1.clone()).unwrap_or(decl.name.1.clone()), "this value of a static in a section (it must be stored as data)"));
            }
        }
    }
    for (name, (t, f)) in ctx.globals.iter().collect::<BTreeMap<_, _>>() {
        // a `const` stored as data never changes: LLVM may put its value into the code
        let fixed = *f == file && data.contains_key(name.as_str()) && decls.get(name.as_str()).is_some_and(|d| d.kind == GlobalKind::Const);
        let value = if *f == file { data.get(name.as_str()) } else { None };
        let ty = value.map_or_else(|| ctx.ll(t), |v| v.0.clone());
        let _ = writeln!(globals, "{} = {} {ty}", symbol(name), if fixed { "constant" } else if *f == file { "global" } else { "external global" });
        if *f == file {
            globals.pop();
            let _ = write!(globals, " {}", value.map_or("zeroinitializer", |v| &v.1));
            if let Some(sec) = decls.get(name.as_str()).and_then(|d| d.section.as_ref()) {
                let _ = write!(globals, ", section \"{sec}\"");
            }
            globals.push('\n');
            if decls.get(name.as_str()).is_some_and(|d| d.export || d.section.is_some()) {
                used.push(symbol(name));
            }
            if decls.get(name.as_str()).is_some_and(|d| d.export) {
                let c = name.rsplit("::").next().unwrap_or(name);
                let _ = writeln!(globals, "@\"{c}\" = alias {}, ptr {}", ctx.ll(t), symbol(name));
            }
        }
    }
    if !mine.is_empty() {
        let sig = Sig { ret: Ty::Void, how: Ret::Value, params: Vec::new(), c: false, track: None, req_only: false };
        let mut g = new_gen(project, info, ctx, file, &mut st, &mut externs, &sig, Vec::new());
        for &i in &mine {
            let decl = &program.globals[i];
            if data.contains_key(&decl.name.0) {
                continue;
            }
            let (t, _) = ctx.globals[&decl.name.0].clone();
            let mark = g.temps.len();
            let value = decl.value.as_ref().unwrap();
            let v = if let Ty::Slice(_) = t { g.slice_value(value, &t) } else { g.expr_with(value, Some(t.clone())).map(|v| v.0) };
            if let Ok(v) = v {
                g.store(&symbol(&decl.name.0), &v, &t);
            }
            g.end_temps(mark);
        }
        g.term("ret void");
        let ehf = g.finish_unwinding(false);
        let _ = writeln!(body, "define void {}(){ehf} {{\nentry:\n{}{}}}\n", symbol(&format!("#init.{}", file_stem(&project.files[file].module))), g.allocas, g.body);
        errs.append(&mut g.errs);
    }
    // `asm("...");` outside functions (Rust's `global_asm!`).
    for (text, span) in program.global_asm.iter().filter(|(_, sp)| module_of(project, sp.start) == file) {
        let _ = span;
        for line in text.split('\n') {
            let mut l = String::new();
            for b in line.replace("{{", "{").replace("}}", "}").bytes() {
                if b == b'"' || b == b'\\' || !(0x20..0x7f).contains(&b) {
                    l.push_str(&format!("\\{b:02X}"));
                } else {
                    l.push(b as char);
                }
            }
            let _ = writeln!(body, "module asm \"{l}\"");
        }
    }
    for (name, f, receiver, owner) in module_fns(program, project, file) {
        if f.c_abi {
            continue;
        }
        let Some(sig) = ctx.fns.get(&name).cloned() else { continue };
        let has_this = receiver.is_some() && owner.is_some();
        let (mut text, mut e) = emit_fn(project, info, ctx, file, &mut st, &mut externs, &name, f, has_this, &sig, self_env(ctx, owner.as_ref()), None, "");
        if let Some(sec) = &f.section {
            let at = text.find(" personality ptr ").filter(|p| *p < text.find(" {\nentry:\n").unwrap_or(0)).or_else(|| text.find(" {\nentry:\n"));
            text.insert_str(at.unwrap_or(0), &format!(" section \"{sec}\""));
        }
        body.push_str(&text);
        body.push('\n');
        errs.append(&mut e);
        if f.export || f.section.is_some() {
            used.push(symbol(&name));
        }
        if f.export {
            // `#[unsafe(export)] extern "C" ... fn app_main()`: C finds it under its plain name.
            let c = crate::same_names::short(&name);
            let mut ps: Vec<String> = Vec::new();
            if sig.how == Ret::Sret {
                ps.push("ptr".into());
            }
            ps.extend(sig.params.iter().map(|(m, t)| Sig::param_ll(ctx, *m, t)));
            let ret = match sig.how {
                Ret::Value => ctx.ll(&sig.ret),
                Ret::Sret => "void".into(),
                Ret::Borrow => "ptr".into(),
            };
            let _ = writeln!(body, "@\"{c}\" = alias {ret} ({}), ptr {}\n", ps.join(", "), symbol(&name));
        }
    }
    // Instances of generic code (they may ask for more instances).
    let mut done: HashSet<String> = HashSet::default();
    loop {
        let helper = st.helpers.iter().find(|(k, _)| !done.contains(*k)).map(|(k, v)| (k.clone(), v.clone()));
        if let Some((name, (kind, t))) = helper {
            done.insert(name.clone());
            let (text, mut e) = emit_helper(project, info, ctx, file, &mut st, &mut externs, &name, &kind, &t);
            body.push_str(&text);
            body.push('\n');
            errs.append(&mut e);
            continue;
        }
        let lambda = st.lambdas.iter().find(|(k, _)| !done.contains(*k)).map(|(k, v)| (k.clone(), v.clone()));
        if let Some((name, (f, env, closure))) = lambda {
            done.insert(name.clone());
            match signature(ctx, &f, None, &env) {
                Ok(sig) => {
                    let (text, mut e) = emit_fn(project, info, ctx, file, &mut st, &mut externs, &name, &f, false, &sig, env, closure.as_deref(), "internal ");
                    body.push_str(&text);
                    body.push('\n');
                    errs.append(&mut e);
                }
                Err(d) => errs.push(d),
            }
            continue;
        }
        let next = st.instances.iter().find(|(k, _)| !done.contains(*k)).map(|(k, v)| (k.clone(), v.clone()));
        let Some((inst, (key, env))) = next else {
            // Small functions of other modules that are called here.
            let Some(name) = externs.keys().find(|k| inline.contains_key(*k)).cloned() else { break };
            externs.remove(&name);
            let (f, receiver, owner) = &inline[&name];
            if let (true, Some(sig)) = (done.insert(name.clone()), ctx.fns.get(&name)) {
                let has_this = receiver.is_some() && owner.is_some();
                let (text, mut e) = emit_fn(project, info, ctx, file, &mut st, &mut externs, &name, f, has_this, sig, self_env(ctx, owner.as_ref()), None, "available_externally ");
                body.push_str(&text);
                body.push('\n');
                errs.append(&mut e);
            }
            continue;
        };
        done.insert(inst.clone());
        let g = &ctx.gfns[&key];
        let receiver = match (&g.receiver, &g.owner) {
            (Some(m), Some(o)) => ctx.ty_in(o, &env).map(|t| (*m, t)),
            _ => None,
        };
        match signature(ctx, &g.func, receiver.clone(), &env) {
            Ok(sig) => {
                let (text, mut e) = emit_fn(project, info, ctx, file, &mut st, &mut externs, &inst, &g.func, receiver.is_some(), &sig, env, None, "linkonce_odr ");
                body.push_str(&text);
                body.push('\n');
                errs.append(&mut e);
            }
            Err(d) => errs.push(d),
        }
    }
    uses.append(&mut st.const_uses);
    if !errs.is_empty() {
        return Err(errs);
    }
    let mut out = format!("; Flint module `{}` ({})\n\n", file_stem(&project.files[file].module), CODEGEN_VERSION);
    out.push_str(&st.strings);
    out.push('\n');
    for d in st.decls.iter().chain(externs.values()) {
        out.push_str(d);
        if unwind_native::never_unwinds(d) {
            out.push_str(" nounwind");
        }
        out.push('\n');
    }
    out.push_str(&globals);
    out.push('\n');
    out.push_str(&body);
    st.values.values().for_each(|v| out.push_str(v));
    if !used.is_empty() {
        let list: Vec<String> = used.iter().map(|u| format!("ptr {u}")).collect();
        let _ = writeln!(out, "@llvm.used = appending global [{} x ptr] [{}], section \"llvm.metadata\"", used.len(), list.join(", "));
    }
    Ok(with_comdats(&out))
}

/// The C entry point: gives the globals their values (module by module, in
/// the order they need each other), then calls Flint's `main`; an `i32 main`
/// gives the exit code.
/// `#![noStd]`: `flint_nostd_panic` (called by the freestanding runtime) fills a
/// `std::core::PanicInfo` and calls the program's `#[panicHandler]`.
fn nostd_bridge(program: &Program, ctx: &Ctx) -> String {
    let mut out = format!("; Flint panic bridge ({CODEGEN_VERSION})\n\n");
    // Gives a piece of text to the `send` of a `Writer` (`writerTo`).
    out.push_str("define void @flint_nostd_send(ptr %send, ptr %data, ptr %p, i64 %n) {\nentry:\n  %a = insertvalue { ptr, i64 } undef, ptr %p, 0\n  %t = insertvalue { ptr, i64 } %a, i64 %n, 1\n  call void %send(ptr %data, { ptr, i64 } %t)\n  ret void\n}\n\n");
    let Some(h) = program.funcs.iter().find(|f| f.panic_handler) else { return out };
    let info = Ty::Struct("std::core::PanicInfo".into());
    let ll = ctx.ll(&info);
    let fields = ctx.sfields("std::core::PanicInfo");
    let handler = symbol(&h.name.0);
    let _ = writeln!(out, "declare void {handler}(ptr)\n");
    let _ = writeln!(out, "define void @flint_nostd_panic(ptr %m, i64 %ml, ptr %f, i64 %fl, i32 %line, i32 %col) noreturn {{\nentry:\n  %info = alloca {ll}");
    for (i, (name, _)) in fields.iter().enumerate() {
        let _ = writeln!(out, "  %p{i} = getelementptr {ll}, ptr %info, i32 0, i32 {i}");
        match name.as_str() {
            "message" | "file" => {
                let (p, n) = if name == "message" { ("%m", "%ml") } else { ("%f", "%fl") };
                let _ = writeln!(out, "  %s{i}a = insertvalue {{ ptr, i64 }} undef, ptr {p}, 0\n  %s{i} = insertvalue {{ ptr, i64 }} %s{i}a, i64 {n}, 1\n  store {{ ptr, i64 }} %s{i}, ptr %p{i}");
            }
            "line" => {
                let _ = writeln!(out, "  store i32 %line, ptr %p{i}");
            }
            _ => {
                let _ = writeln!(out, "  store i32 %col, ptr %p{i}");
            }
        }
    }
    let _ = writeln!(out, "  call void {handler}(ptr %info)\n  unreachable\n}}");
    out
}

/// The runtime of a `#![noStd]` program: no C library, only what compiled Flint
/// code calls (panics, a lock for wide atomics, text compare) and the memory
/// functions LLVM may call.
const NOSTD_C: &str = r#"typedef __INT64_TYPE__ int64_t;
typedef __INT32_TYPE__ int32_t;
typedef __UINT64_TYPE__ uint64_t;
typedef __UINT32_TYPE__ uint32_t;
typedef __SIZE_TYPE__ size_t;
int memcmp(const void *x, const void *y, size_t n);

void flint_nostd_panic(const char *m, int64_t ml, const char *f, int64_t fl, int32_t line, int32_t col) __attribute__((noreturn));

static int64_t text_len(const char *s) { int64_t n = 0; while (s[n]) n++; return n; }

/* `file:line:col` */
static __attribute__((noreturn)) void panic_at(const char *m, int64_t ml, const char *at) {
    int64_t n = text_len(at), c2 = n, c1;
    while (c2 > 0 && at[c2 - 1] != ':') c2--;
    c1 = c2 > 0 ? c2 - 1 : 0;
    while (c1 > 0 && at[c1 - 1] != ':') c1--;
    int32_t line = 0, col = 0;
    for (int64_t i = c1; i < c2 - 1; i++) line = line * 10 + (at[i] - '0');
    for (int64_t i = c2; i < n; i++) col = col * 10 + (at[i] - '0');
    int64_t fl = c1 > 0 ? c1 - 1 : n;
    flint_nostd_panic(m, ml, at, fl, line, col);
}

/* "runtime error: <message> (at file:line:col)" */
void flint_panic(const char *msg) {
    const char *p = "runtime error: ";
    int64_t i = 0;
    while (p[i] && msg[i] == p[i]) i++;
    if (p[i]) i = 0;
    int64_t n = text_len(msg), k = n;
    while (k > i + 4 && !(msg[k - 5] == '(' && msg[k - 4] == 'a' && msg[k - 3] == 't' && msg[k - 2] == ' ' )) k--;
    if (k > i + 4 && msg[n - 1] == ')') {
        static char at[256] = { 0 };   // given a value: a bootloader may not clear .bss
        int64_t m = 0;
        for (int64_t j = k - 1; j < n - 1 && m < 255; j++) at[m++] = msg[j];
        at[m] = 0;
        panic_at(msg + i, k - 6 - i, at);
    }
    flint_nostd_panic(msg + i, n - i, "", 0, 0, 0);
}

void flint_panic_index(int64_t i, int64_t len, const char *at) { (void)i; (void)len; panic_at("index out of bounds", 19, at); }
void flint_panic_slice(int64_t lo, int64_t hi, _Bool inclusive, int64_t len, const char *at) { (void)lo; (void)hi; (void)inclusive; (void)len; panic_at("slice out of bounds", 19, at); }
void flint_panic_text(const char *p, int64_t n, const char *at) { panic_at(p, n, at); }
char *flint_text_slice(char *p, int64_t len, int64_t a, int64_t b, const char *at) {
    if (a < 0 || b > len || a > b) panic_at("text slice out of bounds", 24, at);
    if ((a < len && (p[a] & 0xC0) == 0x80) || (b < len && (p[b] & 0xC0) == 0x80)) panic_at("text slice is not on a character boundary", 41, at);
    return p + a;
}
void flint_runtime_error(const char *p, int64_t n, const char *at) { panic_at(p, n, at); }

int32_t flint_str_cmp(const char *a, int64_t an, const char *b, int64_t bn) {
    int64_t n = an < bn ? an : bn;
    for (int64_t i = 0; i < n; i++)
        if (a[i] != b[i]) return (unsigned char)a[i] < (unsigned char)b[i] ? -1 : 1;
    return an < bn ? -1 : an > bn ? 1 : 0;
}

/* 64-bit division for chips that have only the 32-bit one (compiler-rt has these). */
static uint64_t divide(uint64_t n, uint64_t d, uint64_t *rest) {
    if ((n >> 32) == 0 && (d >> 32) == 0) {
        *rest = (uint32_t)n % (uint32_t)d;
        return (uint32_t)n / (uint32_t)d;
    }
    uint64_t q = 0, r = 0;
    for (int i = 63; i >= 0; i--) {
        uint64_t top = r >> 63;
        r = r << 1 | (n >> i & 1);
        if (top || r >= d) { r -= d; q |= (uint64_t)1 << i; }
    }
    *rest = r;
    return q;
}
#define FL_WEAK __attribute__((weak))
FL_WEAK uint64_t __udivdi3(uint64_t a, uint64_t b) { uint64_t r; return divide(a, b, &r); }
FL_WEAK uint64_t __umoddi3(uint64_t a, uint64_t b) { uint64_t r; divide(a, b, &r); return r; }
static uint64_t size_of_number(int64_t a) { return a < 0 ? (uint64_t)0 - (uint64_t)a : (uint64_t)a; }
FL_WEAK int64_t __divdi3(int64_t a, int64_t b) {
    uint64_t r, q = divide(size_of_number(a), size_of_number(b), &r);
    return (int64_t)((a < 0) != (b < 0) ? (uint64_t)0 - q : q);
}
FL_WEAK int64_t __moddi3(int64_t a, int64_t b) {
    uint64_t r;
    divide(size_of_number(a), size_of_number(b), &r);
    return (int64_t)(a < 0 ? (uint64_t)0 - r : r);
}

/* ----- text: a `Writer` without the heap ----- */

/* `send` != 0: every piece goes to `flint_nostd_send(send, data, ...)` (`writerTo` of std::fmt).
   `send` == 0: the text of a `panic` with values, in one fixed buffer; a longer text is cut. */
typedef struct { char *data; int64_t len; int64_t send; } FlStr;
void flint_nostd_send(void *send, void *data, const char *p, int64_t n);
#define PANIC_TEXT 256
static char panic_text[PANIC_TEXT] = { 0 };

void flint_str_push(FlStr *s, const char *p, int64_t n) {
    if (n <= 0) return;
    if (s->send) {
        flint_nostd_send((void *)(size_t)s->send, s->data, p, n);
        s->len += n;
        return;
    }
    s->data = panic_text;
    if (n > PANIC_TEXT - s->len) {
        n = PANIC_TEXT - s->len;
        while (n > 0 && (p[n] & 0xC0) == 0x80) n--;   /* whole characters only */
    }
    for (int64_t i = 0; i < n; i++) panic_text[s->len + i] = p[i];
    s->len += n;
}
static void push_c(FlStr *s, const char *p) { flint_str_push(s, p, text_len(p)); }
static void push_rep(FlStr *s, char c, int64_t n) { for (int64_t i = 0; i < n; i++) flint_str_push(s, &c, 1); }

/* The digits of a 128-bit number; returns their count. Parts of 16 bits are divided
   by 10^4, which needs only 32-bit division. */
static int number_digits(uint64_t hi, uint64_t lo, char *b) {
    uint32_t w[8];
    for (int i = 0; i < 4; i++) { w[i] = (uint32_t)(hi >> (48 - 16 * i)) & 0xFFFF; w[4 + i] = (uint32_t)(lo >> (48 - 16 * i)) & 0xFFFF; }
    char t[44];
    int n = 0, first = 0;
    do {
        uint32_t r = 0;
        while (first < 7 && w[first] == 0) first++;
        for (int i = first; i < 8; i++) { r = r << 16 | w[i]; w[i] = r / 10000; r %= 10000; }
        for (int i = 0; i < 4; i++) { t[n++] = (char)('0' + r % 10); r /= 10; }
    } while (first < 7 || w[7]);
    while (n > 1 && t[n - 1] == '0') n--;
    for (int i = 0; i < n; i++) b[i] = t[n - 1 - i];
    b[n] = 0;
    return n;
}
void flint_str_u128(FlStr *s, uint64_t hi, uint64_t lo) { char b[44]; flint_str_push(s, b, number_digits(hi, lo, b)); }
void flint_str_i128(FlStr *s, uint64_t hi, uint64_t lo) {
    if (hi >> 63) { flint_str_push(s, "-", 1); lo = (uint64_t)0 - lo; hi = ~hi + (lo == 0); }
    flint_str_u128(s, hi, lo);
}
void flint_str_u64(FlStr *s, uint64_t v) { flint_str_u128(s, 0, v); }
void flint_str_i64(FlStr *s, int64_t v) { flint_str_i128(s, v < 0 ? ~(uint64_t)0 : 0, (uint64_t)v); }
void flint_str_bool(FlStr *s, _Bool v) { push_c(s, v ? "true" : "false"); }
void flint_str_pushz(FlStr *s, const char *p) { push_c(s, p); }
/* A `char` as UTF-8. */
void flint_str_char(FlStr *s, uint32_t c) {
    char b[4];
    int n;
    if (c < 0x80) { b[0] = (char)c; n = 1; }
    else if (c < 0x800) { b[0] = (char)(0xC0 | (c >> 6)); b[1] = (char)(0x80 | (c & 0x3F)); n = 2; }
    else if (c < 0x10000) { b[0] = (char)(0xE0 | (c >> 12)); b[1] = (char)(0x80 | ((c >> 6) & 0x3F)); b[2] = (char)(0x80 | (c & 0x3F)); n = 3; }
    else { b[0] = (char)(0xF0 | (c >> 18)); b[1] = (char)(0x80 | ((c >> 12) & 0x3F)); b[2] = (char)(0x80 | ((c >> 6) & 0x3F)); b[3] = (char)(0x80 | (c & 0x3F)); n = 4; }
    flint_str_push(s, b, n);
}
/* Pads the end of the text of a `panic` (a text that is sent on is measured first: std/fmt.fl). */
void flint_str_align(FlStr *s, int64_t start, int64_t width) {
    if (s->send) return;
    int64_t chars = 0, w = width < 0 ? -width : width;
    for (int64_t i = start; i < s->len; i++) if ((panic_text[i] & 0xC0) != 0x80) chars++;
    if (chars >= w) return;
    int64_t pad = w - chars, old = s->len;
    push_rep(s, ' ', pad);
    if (width < 0 || s->len - old < pad) return;
    for (int64_t i = old - 1; i >= start; i--) panic_text[i + pad] = panic_text[i];
    for (int64_t i = 0; i < pad; i++) panic_text[start + i] = ' ';
}

/* `{0:X8}`, `{0:N0}`...: like the function of the same name in the big runtime. */
void flint_str_fmt_int(FlStr *s, uint64_t hi, uint64_t lo, int is_signed, int bits, int letter, int digits) {
    int neg = is_signed && hi >> 63;
    uint64_t mag = neg ? (uint64_t)0 - lo : lo;
    uint64_t mag_hi = neg ? ~hi + (mag == 0) : hi;
    char d[44];
    int up = letter & 0xDF;
    if (up == 'X') {
        if (bits < 64) lo &= ((uint64_t)1 << bits) - 1;
        if (bits <= 64) hi = 0;
        char h[32];
        int n = 0;
        do {
            int x = (int)(lo & 15);
            h[31 - n++] = (char)(x < 10 ? '0' + x : (letter == 'X' ? 'A' : 'a') + x - 10);
            lo = lo >> 4 | hi << 60;
            hi >>= 4;
        } while (lo || hi);
        push_rep(s, '0', digits - n);
        flint_str_push(s, h + 32 - n, n);
        return;
    }
    int n = number_digits(mag_hi, mag, d);
    if (up == 'E') {
        /* d.ddd E+0nn, rounded half to even */
        int prec = digits < 0 ? 6 : digits, exp = n - 1;
        if (n > prec + 1) {
            int k = prec + 1, more = 0;
            for (int i = k + 1; i < n; i++) more |= d[i] != '0';
            if (d[k] > '5' || (d[k] == '5' && (more || ((d[k - 1] - '0') & 1)))) {
                int i = k;
                while (i > 0 && d[i - 1] == '9') d[--i] = '0';
                if (i > 0) d[i - 1]++; else { d[0] = '1'; exp++; }
            }
            n = k;
        }
        if (neg) push_c(s, "-");
        flint_str_push(s, d, 1);
        if (prec > 0) push_c(s, ".");
        flint_str_push(s, d + 1, n - 1);
        push_rep(s, '0', prec - (n - 1));
        char e[5] = { (char)letter, '+', '0', (char)('0' + exp / 10), (char)('0' + exp % 10) };
        flint_str_push(s, e, 5);
        return;
    }
    if (neg) push_c(s, "-");
    if (up == 'D') push_rep(s, '0', digits - n);
    if (up == 'D' || up == 'G') { flint_str_push(s, d, n); return; }
    /* F, N, P */
    if (up == 'P' && (mag | mag_hi)) { d[n++] = '0'; d[n++] = '0'; }
    for (int i = 0; i < n; i++) {
        if (up != 'F' && i > 0 && (n - i) % 3 == 0) push_c(s, ",");
        flint_str_push(s, d + i, 1);
    }
    int prec = digits < 0 ? 2 : digits;
    if (prec > 0) { push_c(s, "."); push_rep(s, '0', prec); }
    if (up == 'P') push_c(s, " %");
}

/* ----- `i32::parse(text)`, `bool::parse(text)` ----- */
static void trim(const char **p, int64_t *n) {
    while (*n > 0 && (**p == ' ' || **p == '\t' || **p == '\n' || **p == '\r' || **p == '\f' || **p == '\v')) { (*p)++; (*n)--; }
    while (*n > 0) {
        char c = (*p)[*n - 1];
        if (c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\f' || c == '\v') (*n)--; else break;
    }
}
int32_t flint_parse_int(const char *p, int64_t n, int32_t bits, _Bool is_signed, int64_t *out) {
    trim(&p, &n);
    int neg = n > 0 && p[0] == '-';
    const char *d = p; int64_t dn = n;
    if (dn > 0 && (d[0] == '+' || d[0] == '-')) { d++; dn--; }
    if (dn == 0) return 1;
    for (int64_t i = 0; i < dn; i++) if (d[i] < '0' || d[i] > '9') return 1;
    if (!is_signed && neg) return 3;
    uint64_t limit = is_signed ? ((uint64_t)1 << (bits - 1)) - (neg ? 0 : 1) : (bits >= 64 ? ~(uint64_t)0 : ((uint64_t)1 << bits) - 1);
    uint64_t v = 0;
    for (int64_t i = 0; i < dn; i++) {
        unsigned digit = (unsigned)(d[i] - '0');
        if (v > (limit - digit) / 10) return 2;
        v = v * 10 + digit;
    }
    *out = neg ? (int64_t)((uint64_t)0 - v) : (int64_t)v;
    return 0;
}
int32_t flint_parse_int128(const char *p, int64_t n, _Bool is_signed, uint64_t *out) {
    trim(&p, &n);
    int neg = n > 0 && p[0] == '-';
    const char *d = p; int64_t dn = n;
    if (dn > 0 && (d[0] == '+' || d[0] == '-')) { d++; dn--; }
    if (dn == 0) return 1;
    for (int64_t i = 0; i < dn; i++) if (d[i] < '0' || d[i] > '9') return 1;
    if (!is_signed && neg) return 3;
    uint32_t w[4] = { 0, 0, 0, 0 };
    for (int64_t i = 0; i < dn; i++) {
        uint64_t c = (uint64_t)(d[i] - '0');
        for (int k = 0; k < 4; k++) { c += (uint64_t)w[k] * 10; w[k] = (uint32_t)c; c >>= 32; }
        if (c) return 2;
    }
    uint64_t lo = (uint64_t)w[1] << 32 | w[0], hi = (uint64_t)w[3] << 32 | w[2];
    if (is_signed && hi >> 63 && !(neg && hi << 1 == 0 && lo == 0)) return 2;
    if (neg) { lo = (uint64_t)0 - lo; hi = ~hi + (lo == 0); }
    out[0] = lo;
    out[1] = hi;
    return 0;
}
int32_t flint_parse_bool(const char *p, int64_t n, _Bool *out) {
    trim(&p, &n);
    if (n == 4 && memcmp(p, "true", 4) == 0) { *out = 1; return 0; }
    if (n == 5 && memcmp(p, "false", 5) == 0) { *out = 0; return 0; }
    return 1;
}

/* Wide atomics without atomic instructions: a spin lock (one core, no interrupts sharing it). */
static volatile int flint_atomic_guard = 0;
void flint_atomic_lock(void) { while (flint_atomic_guard) { } flint_atomic_guard = 1; }
void flint_atomic_unlock(void) { flint_atomic_guard = 0; }

void *memcpy(void *d, const void *s, size_t n) { char *a = d; const char *b = s; while (n--) *a++ = *b++; return d; }
void *memmove(void *d, const void *s, size_t n) {
    char *a = d; const char *b = s;
    if (a < b) { while (n--) *a++ = *b++; } else { a += n; b += n; while (n--) *--a = *--b; }
    return d;
}
void *memset(void *d, int c, size_t n) { char *a = d; while (n--) *a++ = (char)c; return d; }
int memcmp(const void *x, const void *y, size_t n) {
    const unsigned char *a = x, *b = y;
    for (; n; n--, a++, b++) if (*a != *b) return *a < *b ? -1 : 1;
    return 0;
}
"#;

fn start_module(program: &Program, project: &Project, info: &Info, ctx: &Ctx, tests: Option<&[String]>) -> String {
    let mut order: Vec<usize> = Vec::new();
    for &i in &info.global_order {
        if let Some((_, f)) = ctx.globals.get(&program.globals[i].name.0) {
            if !order.contains(f) {
                order.push(*f);
            }
        }
    }
    let mut out = format!("; Flint start ({CODEGEN_VERSION})\n\n");
    let mut calls = String::new();
    for f in order {
        let name = symbol(&format!("#init.{}", file_stem(&project.files[f].module)));
        let _ = writeln!(out, "declare void {name}()");
        let _ = writeln!(calls, "  call void {name}()");
    }
    if let Some(tests) = tests {
        let mut table = Vec::new();
        for t in tests {
            let m = symbol(t);
            let _ = writeln!(out, "declare i32 {m}()");
            table.push(format!("ptr {m}"));
        }
        let n = tests.len();
        let _ = writeln!(
            out,
            "\n@flint_tests = internal constant [{n} x ptr] [{}]\ndeclare i32 @flint_test_main(i32, ptr, ptr, ptr, i32)\n\n\
             define internal i32 @flint_program() {{\nentry:\n{calls}  ret i32 0\n}}\n\n\
             define i32 @main(i32 %argc, ptr %argv) {{\nentry:\n  %r = call i32 @flint_test_main(i32 %argc, ptr %argv, ptr @flint_program, ptr @flint_tests, i32 {n})\n  ret i32 %r\n}}",
            table.join(", ")
        );
        return out;
    }
    // (`main` with a `Result` or a type of the program: `MAIN_EXIT` makes the exit code of it)
    let entry = if ctx.fns.contains_key(crate::checker::MAIN_EXIT) { crate::checker::MAIN_EXIT } else { "main" };
    let int_main = ctx.fns.get(entry).map(|s| s.ret.clone()) == Some(I32);
    let m = symbol(entry);
    // A panic of the main thread runs the cleanup code too, then the program ends.
    let main = "\ndeclare i32 @flint_main(ptr)\n\ndeclare void @flint_env_start(i32, ptr)\n\ndefine i32 @main(i32 %argc, ptr %argv) {\nentry:\n  call void @flint_env_start(i32 %argc, ptr %argv)\n  %r = call i32 @flint_main(ptr @flint_program)\n  ret i32 %r\n}";
    if int_main {
        let _ = writeln!(out, "declare i32 {m}()\n\ndefine internal i32 @flint_program() {{\nentry:\n{calls}  %r = call i32 {m}()\n  ret i32 %r\n}}\n{main}");
    } else {
        let _ = writeln!(out, "declare void {m}()\n\ndefine internal i32 @flint_program() {{\nentry:\n{calls}  call void {m}()\n  ret i32 0\n}}\n{main}");
    }
    out
}

/// Public interface of a module: what other modules may see and call.
fn interface(program: &Program, project: &Project, file: usize) -> String {
    let mut lines: Vec<String> = module_fns(program, project, file)
        .into_iter()
        .map(|(name, f, recv, _)| {
            let params: Vec<String> = f.params.iter().map(|p| format!("{:?} {}", p.mode, p.ty.0)).collect();
            format!("{} {name}({:?}; {})", f.ret.0, recv.map(|r| r.0), params.join(","))
        })
        .collect();
    for s in program.structs.iter().filter(|s| s.name.1.start < s.name.1.end && module_of(project, s.name.1.start) == file) {
        let fields: Vec<String> = s.fields.iter().map(|f| format!("{} {}", f.ty.0, f.name.0)).collect();
        lines.push(format!("struct {} {} {{{}}}", s.copy, s.name.0, fields.join(";")));
    }
    for e in program.enums.iter().filter(|e| e.name.1.start < e.name.1.end && module_of(project, e.name.1.start) == file) {
        let vs: Vec<String> = e.variants.iter().map(|v| format!("{} {:?} {:?}", v.name.0, v.value.as_ref().map(|x| (&x.0, x.1)), match &v.data {
            VariantData::None => String::new(),
            VariantData::Tuple(ts) => ts.iter().map(|t| t.0.to_string()).collect::<Vec<_>>().join(","),
            VariantData::Named(fs) => fs.iter().map(|f| format!("{} {}", f.ty.0, f.name.0)).collect::<Vec<_>>().join(","),
        })).collect();
        lines.push(format!("enum {} {:?} {:?} {:?} {{{}}}", e.name.0, e.copy.is_some(), e.repr.as_ref().map(|r| &r.0), e.default.as_ref().map(|d| &d.0), vs.join(";")));
    }
    for g in program.globals.iter().filter(|g| g.name.1.start < g.name.1.end && module_of(project, g.name.1.start) == file) {
        let value = g.value.as_ref().and_then(|v| const_int(&v.0, &HashMap::default()));
        lines.push(format!("global {:?} {:?} {} {value:?}", g.kind, g.ty.as_ref().map(|t| t.0.to_string()), g.name.0));
    }
    // (`if const (T : Trait)` depends on them, also without methods)
    for (i, tr) in program.impls.iter().filter_map(|i| Some((i, i.trait_name.as_ref()?))).filter(|(_, tr)| tr.1.start < tr.1.end && module_of(project, tr.1.start) == file) {
        let bounds: Vec<String> = i.wheres.iter().map(|w| format!("{} : {}", w.param.0, w.traits.iter().map(|t| t.0.as_str()).collect::<Vec<_>>().join(", "))).collect();
        lines.push(format!("impl {} for {} where {}", tr.0, impl_target(i), bounds.join("; ")));
    }
    for a in program.aliases.iter().filter(|a| a.name.1.start < a.name.1.end && module_of(project, a.name.1.start) == file) {
        lines.push(format!("type {} = {}", a.name.0, a.target.0));
    }
    lines.sort();
    lines.join("\n")
}

/// The type an `impl` is for, as a type: `T[N]`, `T[]`, `u8[]`, `Pair<A, B>`, `Player`.
fn impl_target(imp: &ImplBlock) -> TypeExpr {
    imp.target_type()
}

/// The structs and function signatures of the compiled modules.
fn program_ctx(program: &Program, project: &Project, info: &Info, mods: &HashSet<usize>, errs: &mut Vec<Diag>) -> Ctx {
    let mut ctx = Ctx {
        closures: RefCell::default(),
        structs: RefCell::new(HashMap::default()),
        aligned: {
            let structs = program.structs.iter().map(|s| (&s.name.0, &s.align));
            let enums = program.enums.iter().map(|e| (&e.name.0, &e.align));
            structs.chain(enums).filter_map(|(n, a)| Some((n.clone(), a.as_ref()?.0))).collect()
        },
        unions: program.structs.iter().filter(|s| s.union).map(|s| s.name.0.clone()).collect(),
        no_drop: program.impls.iter().filter(|i| i.trait_name.as_ref().is_some_and(|t| t.0 == "std::core::NoDrop")).map(|i| i.target.0.clone()).collect(),
        target: crate::cfg::Layout::current(),
        unwind: Unwind::None,
        no_std: false,
        packed: program.structs.iter().filter(|s| s.packed).map(|s| s.name.0.clone()).collect(),
        borrow_fields: info.borrow_fields.clone(),
        borrow_types: info.borrow_types.clone(),
        gstructs: HashMap::default(),
        insts: RefCell::new(HashMap::default()),
        gfns: HashMap::default(),
        defaults: info.default_methods.iter().cloned().collect(),
        slice_owners: {
            let mut v: Vec<String> = info.slice_owners.iter().cloned().collect();
            v.sort();
            v
        },
        tuple_owners: {
            let mut v: Vec<(String, Vec<String>, TypeExpr)> = Vec::new();
            for i in program.impls.iter().filter(|i| i.target_tuple.is_some()) {
                let params: Vec<String> = i.generics.iter().map(|g| g.name.0.clone()).collect();
                // (the same text with other parameters is another type: `(T, U)` with `T` a struct)
                if !v.iter().any(|(o, p, _)| *o == i.target.0 && *p == params) {
                    v.push((i.target.0.clone(), params, impl_target(i)));
                }
            }
            v
        },
        builtin_impls: program
            .impls
            .iter()
            // Every impl: a trait impl may be in another module than its type
            // (`impl MyTrait for String` in the main file).
            .filter(|i| i.target.1.start < i.target.1.end)
            .flat_map(|i| i.methods.iter().map(move |m| (format!("{}::{}", i.target.0, m.func.name.0), module_of(project, i.target.1.start))))
            // Functions made by a `#[derive(...)]`: they have the names of the module with
            // it, but are compiled as a file of their own.
            .chain(program.funcs.iter().filter(|f| project.origin_at(f.name.1.start).is_some()).map(|f| (f.name.0.clone(), module_of(project, f.name.1.start))))
            .collect(),
        trait_args: info
            .default_methods
            .iter()
            .filter_map(|(m, d)| {
                let args = crate::trait_defaults::default_body_args(program, m, d);
                let imp = args.first()?.1;
                let args = args.into_iter().map(|(n, _, t)| (n, t)).collect();
                Some((m.clone(), (imp.generics.iter().map(|g| g.name.0.clone()).collect(), impl_target(imp), args)))
            })
            .collect(),
        open_traits: RefCell::default(),
        trait_impls: program.impls.iter().filter_map(|i| Some((i.trait_name.as_ref()?.0.clone(), i))).fold(HashMap::default(), |mut m: HashMap<_, Vec<_>>, (tr, i)| {
            m.entry(tr).or_default().push((i.generics.iter().map(|g| g.name.0.clone()).collect(), impl_target(i), i.wheres.clone()));
            m
        }),
        trait_supers: program.traits.iter().filter(|t| !t.supers.is_empty()).map(|t| (t.name.0.clone(), t.supers.iter().map(|s| s.0.clone()).collect())).collect(),
        trait_assoc: program.traits.iter().filter(|t| !t.assoc.is_empty()).map(|t| (t.name.0.clone(), t.assoc.iter().map(|a| a.0.clone()).collect())).collect(),
        blanket_owners: program
            .impls
            .iter()
            .filter(|i| i.generics.len() == 1 && i.generics[0].name.0 == i.target.0)
            .filter_map(|i| Some((i.trait_name.as_ref()?.0.clone(), i.target.0.clone())))
            .collect(),
        impl_assoc: program
            .impls
            .iter()
            .flat_map(|i| {
                let tr = i.trait_name.as_ref().map(|t| t.0.clone()).unwrap_or_default();
                let target = impl_target(i);
                let gs: Vec<String> = i.generics.iter().map(|g| g.name.0.clone()).collect();
                let targs: Vec<TypeExpr> = i.trait_args.iter().map(|a| a.0.clone()).collect();
                i.assoc.iter().map(move |(a, te)| ((i.target.0.clone(), tr.clone(), a.0.clone()), (gs.clone(), target.clone(), te.0.clone(), targs.clone(), i.wheres.clone())))
            })
            .fold(HashMap::default(), |mut m: HashMap<_, Vec<_>>, (k, v)| {
                m.entry(k).or_default().push(v);
                m
            }),
        enums: HashMap::default(),
        fns: HashMap::default(),
        c_fns: HashMap::default(),
        c_variadic: HashSet::default(),
        drop_types: program.impls.iter().filter(|i| i.trait_name.as_ref().is_some_and(|t| t.0 == "std::core::Drop")).map(|i| i.target.0.clone()).collect(),
        clone_types: program.impls.iter().filter(|i| i.trait_name.as_ref().is_some_and(|t| t.0 == "std::core::Clone")).map(|i| i.target.0.clone()).collect(),
        globals: HashMap::default(),
        consts: HashMap::default(),
        aliases: program.aliases.iter().map(|a| (a.name.0.clone(), a.target.0.clone())).collect(),
    };
    for &i in &info.global_order {
        let g = &program.globals[i];
        if let (GlobalKind::Const, Some(v)) = (g.kind, &g.value) {
            if let Some(n) = const_int(&v.0, &ctx.consts) {
                ctx.consts.insert(g.name.0.clone(), n);
            }
        }
    }
    let ours = |s: &Span| s.start < s.end && mods.contains(&module_of(project, s.start));
    // Enums (the built-in `Option` has no span).
    for e in program.enums.iter().filter(|e| ours(&e.name.1) || e.name.0 == "Option") {
        if ctx.enums.contains_key(&e.name.0) {
            continue;
        }
        let rt = info.enums.get(&e.name.0);
        let tag = rt.and_then(|r| Ty::from_type(r.repr)).unwrap_or(I32);
        let values: Vec<i128> = match rt {
            Some(r) => e.variants.iter().enumerate().map(|(i, v)| r.variants.iter().find(|x| x.name == v.name.0).map(|x| x.value).unwrap_or(i as i128)).collect(),
            None => (0..e.variants.len() as i128).collect(),
        };
        ctx.enums.insert(e.name.0.clone(), (e.clone(), tag, values));
    }
    for s in program.structs.iter().filter(|s| ours(&s.name.1) && !s.generics.is_empty()) {
        ctx.gstructs.insert(s.name.0.clone(), s.clone());
    }
    let structs: Vec<&StructDecl> = program.structs.iter().filter(|s| ours(&s.name.1) && s.generics.is_empty()).collect();
    for s in &structs {
        ctx.structs.borrow_mut().insert(s.name.0.clone(), (s.copy, Vec::new()));
    }
    // Fields may hold other structs: resolve until nothing changes (no
    // recursion is possible without the heap).
    let mut ok: HashSet<String> = HashSet::default();
    for _ in 0..=structs.len() {
        for s in &structs {
            if ok.contains(&s.name.0) {
                continue;
            }
            let fields: Option<Vec<(String, Ty)>> = s.fields.iter().map(|f| ctx.ty_of(&f.ty.0).map(|t| (f.name.0.clone(), ctx.field_ty(&s.name.0, &f.name.0, t)))).collect();
            let ready = fields.as_ref().is_some_and(|fs| fs.iter().all(|(_, t)| struct_names(t).iter().all(|n| ok.contains(n) || ctx.insts.borrow().contains_key(n))));
            if ready {
                ctx.structs.borrow_mut().get_mut(&s.name.0).unwrap().1 = fields.unwrap();
                ok.insert(s.name.0.clone());
            }
        }
    }
    for s in &structs {
        if !ok.contains(&s.name.0) {
            let bad = s.fields.iter().find(|f| ctx.ty_of(&f.ty.0).is_none()).map(|f| f.ty.1.clone()).unwrap_or(s.name.1.clone());
            errs.push(unsupported(bad, "a field of this type"));
            ctx.structs.borrow_mut().remove(&s.name.0);
        }
    }
    for g in program.globals.iter().filter(|g| ours(&g.name.1)) {
        match g.ty.as_ref().and_then(|t| ctx.ty_of(&t.0)) {
            Some(t) => {
                ctx.globals.insert(g.name.0.clone(), (t, module_of(project, g.name.1.start)));
            }
            None => errs.push(unsupported(g.ty.as_ref().map(|t| t.1.clone()).unwrap_or(g.name.1.clone()), "a global of this type")),
        }
    }
    for i in (0..project.files.len()).filter(|i| mods.contains(i)) {
        for (name, f, recv, owner) in module_fns(program, project, i) {
            let self_ty = self_env(&ctx, owner.as_ref());
            let receiver = match (recv, owner) {
                (Some(m), Some(o)) => match ctx.ty_of(&o) {
                    Some(t) => Some((m.0, t)),
                    None => {
                        errs.push(unsupported(f.name.1.clone(), "a method of this type"));
                        continue;
                    }
                },
                _ => None,
            };
            if f.c_abi {
                let c = crate::same_names::short(&name);
                ctx.c_fns.insert(name.clone(), c);
                if f.variadic {
                    ctx.c_variadic.insert(name.clone());
                }
            }
            match signature(&ctx, f, receiver, &self_ty) {
                Ok(s) => {
                    ctx.fns.insert(name, s);
                }
                // A method with types not supported yet (e.g. `Printable::write`)
                // is reported only where it is called.
                Err(_) if owner_is_method(&name) => {}
                Err(d) => errs.push(d),
            }
        }
    }
    // Generic code: compiled for each use.
    for f in program.funcs.iter().filter(|f| ours(&f.name.1) && !f.generics.is_empty()) {
        let params = f.generics.iter().map(|g| g.name.0.clone()).collect();
        ctx.gfns.insert(f.name.0.clone(), GenFn { func: f.clone(), params, owner: None, receiver: None });
    }
    for imp in program.impls.iter().filter(|i| ours(&i.target.1)) {
        let generic = !imp.generics.is_empty();
        let owner = impl_target(imp);
        for m in imp.methods.iter().filter(|m| m.has_body && !m.is_extern && (generic || !m.func.generics.is_empty())) {
            let params = imp.generics.iter().chain(&m.func.generics).map(|g| g.name.0.clone()).collect();
            let key = format!("{}::{}", imp.target.0, m.func.name.0);
            // (`I::Item` in a method of `impl<I> ... where I : Iterator`)
            let mut func = m.func.clone();
            func.wheres.extend(imp.wheres.iter().cloned());
            ctx.gfns.insert(key, GenFn { func, params, owner: Some(owner.clone()), receiver: m.receiver.as_ref().map(|r| r.0) });
        }
    }
    // Default bodies of trait methods, compiled with `Self` = the type that uses them.
    for t in program.traits.iter().filter(|t| ours(&t.name.1)) {
        for m in t.methods.iter().filter(|m| m.has_body) {
            let owner = TypeExpr::Named { name: "Self".into(), mark: Mode::Read, legacy: None };
            let key = format!("{}::{}", t.name.0, m.func.name.0);
            let params = t.generics.iter().chain(&m.func.generics).map(|g| g.name.0.clone()).collect();
            ctx.gfns.insert(key, GenFn { func: m.func.clone(), params, owner: Some(owner), receiver: m.receiver.as_ref().map(|r| r.0) });
        }
    }
    ctx
}

/// `Type::name`: a method (its errors are reported where it is called).
fn owner_is_method(name: &str) -> bool {
    name.contains("::") && name.rsplit_once("::").is_some_and(|(o, _)| o.chars().last().is_some_and(|c| c.is_alphanumeric() || c == ')'))
}

fn struct_names(t: &Ty) -> Vec<String> {
    match t {
        Ty::Struct(n) => vec![n.clone()],
        Ty::Tuple(items) => items.iter().flat_map(struct_names).collect(),
        Ty::Array(e, _) | Ty::Slice(e) => struct_names(e),
        _ => Vec::new(),
    }
}

/// One line of `cache.txt`: `module src_hash iface_hash dep=iface ...`
struct Entry {
    src: String,
    deps: BTreeMap<String, String>,
}

fn read_cache(path: &Path) -> HashMap<String, Entry> {
    let mut map = HashMap::default();
    let Ok(text) = std::fs::read_to_string(path) else { return map };
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(m), Some(src), Some(_iface)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let deps = parts.filter_map(|p| p.split_once('=')).map(|(a, b)| (a.to_string(), b.to_string())).collect();
        map.insert(m.to_string(), Entry { src: src.to_string(), deps });
    }
    map
}

fn run_clang(clang: &str, args: &[&str]) -> Result<(), Failure> {
    let out = Command::new(clang).args(args).output().map_err(|e| {
        Failure::Tool(format!(
            "cannot start `{clang}`: {e}\nhelp: install LLVM/clang (on Windows it is looked for also in `C:\\Program Files\\LLVM\\bin`), put it on PATH, or set FLINT_CLANG to the clang program"
        ))
    })?;
    if !out.status.success() {
        return Err(Failure::Tool(format!(
            "`{clang} {}` failed:\n{}{}",
            args.join(" "),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )));
    }
    Ok(())
}

/// Small C runtime: printing and stopping on errors. Compiled once into `build/`.
const RUNTIME_C: &str = r#"#ifdef _WIN32
/* Winsock 2 must come before windows.h. */
#include <winsock2.h>
#include <ws2tcpip.h>
#include <errno.h>
#include <fcntl.h>
#include <io.h>
#endif
#include <stdio.h>
#include <stdarg.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
#include <math.h>

/* One `print` is one line, also when several threads print at once: the line
   is written under the lock of `stdout` (like Rust's `println!`). */
#ifdef _WIN32
#define FL_OUT_LOCK() _lock_file(stdout)
#define FL_OUT_UNLOCK() _unlock_file(stdout)
#else
#define FL_OUT_LOCK() flockfile(stdout)
#define FL_OUT_UNLOCK() funlockfile(stdout)
#endif

typedef struct { char *data; int64_t len, cap; } FlStr;
void flint_str_push(FlStr *s, const char *p, int64_t n);

/* ----- where the text of a thread goes -----
   `print`, `eprint` and the messages of panics go to the standard output and error, or
   into a capture (`flint test` shows the text of a test only when it fails). A thread
   started by `flint_thread_spawn` writes to the same place as the one that started it.
   Every program may use these functions (SPEC 17, "Threads in the runtime"). */
typedef struct { uint32_t users; FlStr text; } FlCapture;
static _Thread_local FlCapture *fl_capture;

/* A new capture; it ends with `flint_capture_free`. NULL = out of memory. */
FlCapture *flint_capture_new(void) {
    FlCapture *c = calloc(1, sizeof *c);
    if (c) c->users = 1;
    return c;
}
void flint_capture_free(FlCapture *c) {
    if (c && __atomic_sub_fetch(&c->users, 1, __ATOMIC_ACQ_REL) == 0) { free(c->text.data); free(c); }
}
/* From now on this thread writes into `c` (NULL: the ordinary output); gives what was set before. */
FlCapture *flint_capture_set(FlCapture *c) {
    FlCapture *before = fl_capture;
    fl_capture = c;
    return before;
}
/* Copies the text written so far, at most `cap` bytes; gives its whole length. */
int64_t flint_capture_text(FlCapture *c, uint8_t *buf, int64_t cap) {
    FL_OUT_LOCK();
    int64_t n = c->text.len, m = n < cap ? n : cap;
    if (m > 0) memcpy(buf, c->text.data, (size_t)m);
    FL_OUT_UNLOCK();
    return n;
}
static void fl_write(FILE *f, const char *p, int64_t n) {
    FL_OUT_LOCK();
    if (fl_capture) flint_str_push(&fl_capture->text, p, n);
    else {
        /* (after what was printed before) */
        if (f == stderr) fflush(stdout);
        fwrite(p, 1, (size_t)n, f);
    }
    FL_OUT_UNLOCK();
}
static void fl_writef(FILE *f, const char *fmt, ...) {
    char fixed[400], *p = fixed;
    va_list a;
    va_start(a, fmt);
    int n = vsnprintf(fixed, sizeof fixed, fmt, a);
    va_end(a);
    if (n >= (int)sizeof fixed && (p = malloc((size_t)n + 1)) != NULL) {
        va_start(a, fmt);
        vsnprintf(p, (size_t)n + 1, fmt, a);
        va_end(a);
    } else if (n >= (int)sizeof fixed) { p = fixed; n = (int)sizeof fixed - 1; }
    if (n > 0) fl_write(f, p, n);
    if (p != fixed) free(p);
}
/* The whole program ends because of an error: the text of this thread is not lost. */
static __attribute__((noreturn)) void fl_end(const char *msg) {
    if (fl_capture) fwrite(fl_capture->text.data, 1, (size_t)fl_capture->text.len, stderr);
    fflush(stdout);
    fputs(msg, stderr);
    exit(1);
}

void flint_print_str(const char *s, _Bool nl) { fl_writef(stdout, nl ? "%s\n" : "%s", s); }
void flint_print_i64(int64_t v) { fl_writef(stdout, "%lld\n", (long long)v); }
void flint_print_u64(uint64_t v) { fl_writef(stdout, "%llu\n", (unsigned long long)v); }
void flint_print_bool(_Bool b) { fl_writef(stdout, b ? "true\n" : "false\n"); }

/* Like Rust's `{}` for floats: the shortest digits that read back the same
   number, written without an exponent (3.0 -> "3", 0.1 -> "0.1"). */
static int float_text(char *out, double v, int is_f32) {
    if (isnan(v)) return sprintf(out, "NaN");
    if (isinf(v)) return sprintf(out, v < 0 ? "-inf" : "inf");
    char buf[64];
    for (int p = 1; p <= 17; p++) {
        snprintf(buf, sizeof buf, "%.*e", p - 1, v);
        double back = strtod(buf, NULL);
        if (is_f32 ? (float)back == (float)v : back == v) break;
    }
    char digits[32];
    int nd = 0, neg = 0, n = 0;
    char *c = buf;
    if (*c == '-') { neg = 1; c++; }
    for (; *c && *c != 'e'; c++) if (*c >= '0' && *c <= '9') digits[nd++] = *c;
    int exp = atoi(c + 1);
    while (nd > 1 && digits[nd - 1] == '0') nd--;
    if (nd == 1 && digits[0] == '0') exp = 0;
    int point = exp + 1;
    if (neg) out[n++] = '-';
    if (point <= 0) {
        out[n++] = '0'; out[n++] = '.';
        for (int i = 0; i < -point; i++) out[n++] = '0';
        for (int i = 0; i < nd; i++) out[n++] = digits[i];
    } else if (point >= nd) {
        for (int i = 0; i < nd; i++) out[n++] = digits[i];
        for (int i = nd; i < point; i++) out[n++] = '0';
    } else {
        for (int i = 0; i < point; i++) out[n++] = digits[i];
        out[n++] = '.';
        for (int i = point; i < nd; i++) out[n++] = digits[i];
    }
    out[n] = 0;
    return n;
}
static void print_float(double v, int is_f32) {
    char buf[400];
    float_text(buf, v, is_f32);
    fl_writef(stdout, "%s\n", buf);
}
void flint_print_f64(double v) { print_float(v, 0); }
void flint_print_f32(float v) { print_float(v, 1); }

/* ----- panics -----
   The message is written to stderr, then the panic leaves the running functions, which
   clean up (see unwind_native.rs), up to `flint_catch`. Where nothing catches it (a
   thread started by C), the program ends. */

static _Thread_local int fl_catching, fl_panicking;
static _Thread_local FlStr fl_message;
static __attribute__((noreturn)) void fl_throw(void);

static __attribute__((noreturn)) void fl_raise(const char *p, int64_t n) {
    if (fl_panicking) {
        fl_end("runtime error: this panic came while cleaning up after another one, so the program ends\n");
    }
    if (!fl_catching) fl_end("");
    fl_message.len = 0;
    flint_str_push(&fl_message, p, n);
    fl_panicking = 1;
    fl_throw();
}

/* A panic would leave an `extern "C"` function. */
void flint_panic_in_c(void) {
    fl_end("runtime error: a panic cannot leave an `extern \"C\"` function, so the program ends\n");
}

/* fl_try: calls `f(arg)`; whether it panicked. */
#if defined(_MSC_VER)
/* A C++ exception: the frame handler the code uses cleans up only for these. */
#define FL_EXCEPTION 0xE06D7363
static ULONG_PTR fl_mark;
static __attribute__((noreturn)) void fl_throw(void) {
    ULONG_PTR a[4] = { 0x19930520, (ULONG_PTR)&fl_mark, 0, 0 };
    RaiseException(FL_EXCEPTION, EXCEPTION_NONCONTINUABLE, 4, a);
    exit(1);
}
static int fl_ours(EXCEPTION_POINTERS *e) {
    EXCEPTION_RECORD *r = e->ExceptionRecord;
    return r->ExceptionCode == FL_EXCEPTION && r->NumberParameters == 4 && r->ExceptionInformation[1] == (ULONG_PTR)&fl_mark ? EXCEPTION_EXECUTE_HANDLER : EXCEPTION_CONTINUE_SEARCH;
}
static __attribute__((noinline)) int fl_try(void (*f)(void *), void *arg) {
    __try { f(arg); return 0; }
    __except (fl_ours(GetExceptionInformation())) { return 1; }
}
#elif defined(__wasm__)
static __attribute__((noreturn)) void fl_throw(void) { exit(1); }
static int fl_try(void (*f)(void *), void *arg) { f(arg); return 0; }
#else
#include <setjmp.h>
#include <unwind.h>
static _Thread_local struct _Unwind_Exception fl_exception;
static _Thread_local jmp_buf *fl_target;
static int fl_try(void (*f)(void *), void *arg);
/* Called before every function that is left: at `fl_try` the panic is caught. */
static _Unwind_Reason_Code fl_stop(int v, _Unwind_Action a, _Unwind_Exception_Class c, struct _Unwind_Exception *e, struct _Unwind_Context *x, void *p) {
    (void)v; (void)c; (void)e; (void)p;
    if ((a & _UA_END_OF_STACK) || _Unwind_GetRegionStart(x) == (uintptr_t)fl_try) longjmp(*fl_target, 1);
    return _URC_NO_REASON;
}
static __attribute__((noreturn)) void fl_throw(void) {
    memset(&fl_exception, 0, sizeof fl_exception);
    _Unwind_ForcedUnwind(&fl_exception, fl_stop, NULL);
    exit(1);
}
static __attribute__((noinline)) int fl_try(void (*f)(void *), void *arg) {
    jmp_buf here, *volatile outer = fl_target;
    if (setjmp(here)) { fl_target = outer; return 1; }
    fl_target = &here;
    f(arg);
    fl_target = outer;
    return 0;
}
#endif

/* Calls `f(arg)`; when it panics, adds the message to `message` and gives true. */
_Bool flint_catch(void (*f)(void *), void *arg, FlStr *message) {
    fl_catching++;
    int bad = fl_try(f, arg);
    fl_catching--;
    if (bad) {
        fl_panicking = 0;
        flint_str_push(message, fl_message.data, fl_message.len);
        free(fl_message.data);
        memset(&fl_message, 0, sizeof fl_message);
    }
    return bad;
}

typedef struct { int32_t (*f)(void); int32_t code; } FlProgram;
static void fl_program(void *p) { FlProgram *q = p; q->code = q->f(); }
/* The main thread: after a panic (and cleaning up) the program ends with the code 1. */
int32_t flint_main(int32_t (*program)(void)) {
    FlProgram run = { program, 0 };
    fl_catching++;
    return fl_try(fl_program, &run) ? 1 : run.code;
}

/* Reports `runtime error: message (at place)` and panics. */
static __attribute__((noreturn)) void fl_fail(const char *msg, const char *at) {
    fl_writef(stderr, "runtime error: %s (at %s)\n", msg, at);
    fl_raise(msg, (int64_t)strlen(msg));
}

void flint_panic_index(int64_t i, int64_t len, const char *at) {
    char m[160];
    snprintf(m, sizeof m, "index %lld is out of bounds: the array has %lld element%s", (long long)i, (long long)len, len == 1 ? "" : "s");
    fl_fail(m, at);
}

void flint_panic_slice(int64_t lo, int64_t hi, _Bool inclusive, int64_t len, const char *at) {
    char m[200];
    int64_t end = inclusive ? hi + 1 : hi;
    if (lo < 0 || end > len)
        snprintf(m, sizeof m, "slice %lld%s%lld is out of bounds: the array has %lld element%s",
                 (long long)lo, inclusive ? ".." : "..<", (long long)hi, (long long)len, len == 1 ? "" : "s");
    else
        snprintf(m, sizeof m, "slice %lld%s%lld starts after its end", (long long)lo, inclusive ? ".." : "..<", (long long)hi);
    fl_fail(m, at);
}

char *flint_text_slice(char *p, int64_t len, int64_t a, int64_t b, const char *at) {
    if (a < 0 || b > len || a > b) {
        char m[200];
        snprintf(m, sizeof m, "text slice %lld..<%lld is out of bounds: the text has %lld byte%s", (long long)a, (long long)b, (long long)len, len == 1 ? "" : "s");
        fl_fail(m, at);
    }
    int64_t bad = (a < len && (p[a] & 0xC0) == 0x80) ? a : (b < len && (p[b] & 0xC0) == 0x80) ? b : -1;
    if (bad >= 0) {
        char m[200];
        snprintf(m, sizeof m, "text slice %lld..<%lld: byte %lld is inside a character, not on its start", (long long)a, (long long)b, (long long)bad);
        fl_fail(m, at);
    }
    return p + a;
}

/* `msg` is the whole line: `runtime error: [panic: ]message (at place)`. */
void flint_panic(const char *msg) {
    fl_writef(stderr, "%s\n", msg);
    if (strncmp(msg, "runtime error: ", 15) == 0) msg += 15;
    if (strncmp(msg, "panic: ", 7) == 0) msg += 7;
    int64_t n = (int64_t)strlen(msg);
    for (int64_t i = n - 5; i > 0; i--)
        if (strncmp(msg + i, " (at ", 5) == 0) { n = i; break; }
    fl_raise(msg, n);
}

/* ----- the heap and text ----- */

void *flint_alloc(int64_t n) {
    void *p = malloc(n > 0 ? (size_t)n : 1);
    if (!p) { fflush(stdout); fprintf(stderr, "runtime error: panic: out of memory (could not allocate %lld more bytes)\n", (long long)n); exit(1); }
    return p;
}
static void *grow(void *p, int64_t n) {
    void *q = realloc(p, n > 0 ? (size_t)n : 1);
    if (!q) { fflush(stdout); fprintf(stderr, "runtime error: panic: out of memory (could not allocate %lld more bytes)\n", (long long)n); exit(1); }
    return q;
}

/* ----- std::alloc: room for `count` values of `size` bytes; NULL when the heap is full. ----- */

#ifdef _WIN32
#include <malloc.h>
#endif
/* What `malloc` guarantees; a bigger alignment (`#[align(64)]`) needs its own functions. */
#define FL_MALLOC_ALIGN ((int64_t)(2 * sizeof(void *)))
static int fl_bytes(int64_t count, int64_t size, size_t *out) {
    uint64_t n;
    if (__builtin_mul_overflow((uint64_t)count, (uint64_t)size, &n) || n > (uint64_t)PTRDIFF_MAX) return 0;
    *out = n > 0 ? (size_t)n : 1;
    return 1;
}
static void *fl_aligned_alloc(size_t n, size_t align) {
#ifdef _WIN32
    return _aligned_malloc(n, align);
#else
    void *p;
    return posix_memalign(&p, align, n) == 0 ? p : NULL;
#endif
}
void flint_heap_dealloc(void *p, int64_t align) {
#ifdef _WIN32
    if (align > FL_MALLOC_ALIGN) { _aligned_free(p); return; }
#endif
    (void)align;
    free(p);
}
void *flint_heap_alloc(int64_t count, int64_t size, int64_t align) {
    size_t n;
    if (!fl_bytes(count, size, &n)) return NULL;
    return align > FL_MALLOC_ALIGN ? fl_aligned_alloc(n, (size_t)align) : malloc(n);
}
void *flint_heap_realloc(void *p, int64_t old, int64_t count, int64_t size, int64_t align) {
    size_t n, o;
    if (!fl_bytes(count, size, &n)) return NULL;
    if (align <= FL_MALLOC_ALIGN) return realloc(p, n);
    void *q = fl_aligned_alloc(n, (size_t)align);
    if (!q) return NULL;
    if (!fl_bytes(old, size, &o)) o = 0;
    memcpy(q, p, o < n ? o : n);
    flint_heap_dealloc(p, align);
    return q;
}

/* Room for `add` more bytes (like the interpreter: at least double, at least 8). */
void flint_str_reserve(FlStr *s, int64_t add) {
    int64_t need = s->len + add;
    if (need <= s->cap) return;
    int64_t cap = s->cap * 2 > need ? s->cap * 2 : need;
    if (cap < 8) cap = 8;
    s->data = grow(s->data, cap);
    s->cap = cap;
}
void flint_str_push(FlStr *s, const char *p, int64_t n) {
    if (n <= 0) return;
    flint_str_reserve(s, n);
    memcpy(s->data + s->len, p, (size_t)n);
    s->len += n;
}
static void push_c(FlStr *s, const char *p) { flint_str_push(s, p, (int64_t)strlen(p)); }
static void push_rep(FlStr *s, char c, int64_t n) { for (int64_t i = 0; i < n; i++) flint_str_push(s, &c, 1); }
/* Decimal digits of a whole number, written straight into the text (no `snprintf`). */
void flint_str_u64(FlStr *s, uint64_t v) {
    char b[24];
    int i = 24;
    do { b[--i] = (char)('0' + v % 10); v /= 10; } while (v);
    flint_str_push(s, b + i, 24 - i);
}
void flint_str_i64(FlStr *s, int64_t v) {
    if (v < 0) { flint_str_push(s, "-", 1); flint_str_u64(s, (uint64_t)0 - (uint64_t)v); return; }
    flint_str_u64(s, (uint64_t)v);
}
/* The decimal digits of a 128-bit number (`b` has room for 40 bytes); returns their count.
   Four 32-bit parts are divided by 10^9, because not every compiler has 128-bit numbers. */
static int u128_digits(uint64_t hi, uint64_t lo, char *b) {
    uint32_t w[4] = { (uint32_t)(hi >> 32), (uint32_t)hi, (uint32_t)(lo >> 32), (uint32_t)lo };
    char t[48];
    int n = 0;
    do {
        uint64_t r = 0;
        for (int i = 0; i < 4; i++) { r = r << 32 | w[i]; w[i] = (uint32_t)(r / 1000000000u); r %= 1000000000u; }
        for (int i = 0; i < 9; i++) { t[n++] = (char)('0' + r % 10); r /= 10; }
    } while (w[0] | w[1] | w[2] | w[3]);
    while (n > 1 && t[n - 1] == '0') n--;
    for (int i = 0; i < n; i++) b[i] = t[n - 1 - i];
    b[n] = 0;
    return n;
}
void flint_str_u128(FlStr *s, uint64_t hi, uint64_t lo) {
    char b[40];
    flint_str_push(s, b, u128_digits(hi, lo, b));
}
void flint_str_i128(FlStr *s, uint64_t hi, uint64_t lo) {
    if (hi >> 63) { flint_str_push(s, "-", 1); lo = (uint64_t)0 - lo; hi = ~hi + (lo == 0); }
    flint_str_u128(s, hi, lo);
}
void flint_str_bool(FlStr *s, _Bool v) { push_c(s, v ? "true" : "false"); }
/* A `char` as UTF-8. */
void flint_str_char(FlStr *s, uint32_t c) {
    char b[4];
    int n;
    if (c < 0x80) { b[0] = (char)c; n = 1; }
    else if (c < 0x800) { b[0] = (char)(0xC0 | (c >> 6)); b[1] = (char)(0x80 | (c & 0x3F)); n = 2; }
    else if (c < 0x10000) { b[0] = (char)(0xE0 | (c >> 12)); b[1] = (char)(0x80 | ((c >> 6) & 0x3F)); b[2] = (char)(0x80 | (c & 0x3F)); n = 3; }
    else { b[0] = (char)(0xF0 | (c >> 18)); b[1] = (char)(0x80 | ((c >> 12) & 0x3F)); b[2] = (char)(0x80 | ((c >> 6) & 0x3F)); b[3] = (char)(0x80 | (c & 0x3F)); n = 4; }
    flint_str_push(s, b, n);
}
void flint_str_pushz(FlStr *s, const char *p) { push_c(s, p); }
void flint_str_f64(FlStr *s, double v, int is_f32) { char b[400]; float_text(b, v, is_f32); push_c(s, b); }

/* Pads the text written since `start` to `width` characters (negative: on the right). */
void flint_str_align(FlStr *s, int64_t start, int64_t width) {
    int64_t chars = 0;
    for (int64_t i = start; i < s->len; i++) if (((unsigned char)s->data[i] & 0xC0) != 0x80) chars++;
    int64_t w = width < 0 ? -width : width;
    if (chars >= w) return;
    int64_t pad = w - chars;
    if (width < 0) { push_rep(s, ' ', pad); return; }
    flint_str_reserve(s, pad);
    memmove(s->data + start + pad, s->data + start, (size_t)(s->len - start));
    memset(s->data + start, ' ', (size_t)pad);
    s->len += pad;
}

/* F / N / P: sign, whole digits (grouped for N and P), fraction, " %" for P. */
static void fixed_text(FlStr *s, int neg, const char *whole, const char *frac, int letter) {
    int group = letter == 'N' || letter == 'n' || letter == 'P' || letter == 'p';
    if (neg) push_c(s, "-");
    int64_t n = (int64_t)strlen(whole);
    for (int64_t i = 0; i < n; i++) {
        if (group && i > 0 && (n - i) % 3 == 0) push_c(s, ",");
        flint_str_push(s, whole + i, 1);
    }
    if (*frac) { push_c(s, "."); push_c(s, frac); }
    if (letter == 'P' || letter == 'p') push_c(s, " %");
}

/* Rounds the exact decimal value of |x| to `prec` fraction digits, half away from zero. */
static void round_fixed(double x, int prec, char *whole, char *frac) {
    static _Thread_local char exact[1700];
    snprintf(exact, sizeof exact, "%.1100f", fabs(x));
    char *dot = strchr(exact, '.');
    int wn = (int)(dot - exact);
    static _Thread_local char d[1800];
    int n = 0;
    for (int i = 0; i < wn; i++) d[n++] = exact[i];
    for (int i = 0; i < prec; i++) d[n++] = dot[1 + i];
    if (dot[1 + prec] >= '5') {
        int i = n;
        for (;;) {
            if (i == 0) { memmove(d + 1, d, (size_t)n); d[0] = '1'; n++; wn++; break; }
            i--;
            if (d[i] == '9') d[i] = '0'; else { d[i]++; break; }
        }
    }
    int k = 0;
    while (k < wn - 1 && d[k] == '0') k++;
    memcpy(whole, d + k, (size_t)(wn - k)); whole[wn - k] = 0;
    memcpy(frac, d + wn, (size_t)prec); frac[prec] = 0;
}

void flint_str_fmt_float(FlStr *s, double x, int letter, int digits) {
    if (isnan(x)) { push_c(s, "NaN"); return; }
    if (isinf(x)) { push_c(s, x > 0 ? "Infinity" : "-Infinity"); return; }
    switch (letter) {
    case 'F': case 'f': case 'N': case 'n': case 'P': case 'p': {
        int prec = digits < 0 ? 2 : digits;
        double v = (letter == 'P' || letter == 'p') ? x * 100.0 : x;
        static _Thread_local char whole[400], frac[128];
        round_fixed(v, prec, whole, frac);
        int zero = strcmp(whole, "0") == 0;
        for (char *c = frac; *c; c++) if (*c != '0') zero = 0;
        fixed_text(s, v < 0 && !zero, whole, frac, letter);
        return;
    }
    case 'E': case 'e': {
        int prec = digits < 0 ? 6 : digits;
        char b[200];
        snprintf(b, sizeof b, "%.*e", prec, x);
        char *e = strchr(b, 'e');
        int ex = atoi(e + 1);
        *e = 0;
        push_c(s, b);
        char t[16];
        snprintf(t, sizeof t, "%c%c%03d", letter, ex < 0 ? '-' : '+', ex < 0 ? -ex : ex);
        push_c(s, t);
        return;
    }
    default:
        flint_str_f64(s, x, 0);
    }
}

/* `hi` and `lo`: the two halves of the number widened to 128 bits. */
void flint_str_fmt_int(FlStr *s, uint64_t hi, uint64_t lo, int is_signed, int bits, int letter, int digits) {
    int neg = is_signed && hi >> 63;
    uint64_t mag = neg ? (uint64_t)0 - lo : lo;
    uint64_t mag_hi = neg ? ~hi + (mag == 0) : hi;
    char d[40];
    u128_digits(mag_hi, mag, d);
    int w = digits < 0 ? 0 : digits;
    switch (letter) {
    case 'D': case 'd':
        if (neg) push_c(s, "-");
        push_rep(s, '0', w - (int)strlen(d));
        push_c(s, d);
        return;
    case 'X': case 'x': {
        uint64_t m = bits >= 64 ? ~(uint64_t)0 : (((uint64_t)1 << bits) - 1);
        uint64_t r = lo & m;
        char h[40];
        if (bits > 64 && hi) snprintf(h, sizeof h, letter == 'X' ? "%llX%016llX" : "%llx%016llx", (unsigned long long)hi, (unsigned long long)r);
        else snprintf(h, sizeof h, letter == 'X' ? "%llX" : "%llx", (unsigned long long)r);
        push_rep(s, '0', w - (int)strlen(h));
        push_c(s, h);
        return;
    }
    case 'G': case 'g':
        if (neg) push_c(s, "-");
        push_c(s, d);
        return;
    case 'F': case 'f': case 'N': case 'n': case 'P': case 'p': {
        char whole[48], frac[128];
        snprintf(whole, sizeof whole, "%s%s", d, ((letter == 'P' || letter == 'p') && (mag | mag_hi)) ? "00" : "");
        int prec = digits < 0 ? 2 : digits;
        memset(frac, '0', (size_t)prec); frac[prec] = 0;
        fixed_text(s, neg, whole, frac, letter);
        return;
    }
    default:
        { double x = strtod(d, NULL); flint_str_fmt_float(s, neg ? -x : x, letter, digits); }
    }
}

void flint_print_text(const char *p, int64_t n, _Bool nl) { fl_writef(stdout, nl ? "%.*s\n" : "%.*s", (int)n, p); }

/* `print` / `println` write a line into a buffer of their thread and give it to the
   standard output at once. The buffer is kept for the next line, so printing
   allocates memory only for the first line and for longer lines. */
static _Thread_local FlStr fl_out_pool;
void flint_out_take(FlStr *w) {
    *w = fl_out_pool;
    w->len = 0;
    fl_out_pool.data = NULL;
    fl_out_pool.len = fl_out_pool.cap = 0;
}
static void fl_out_give(FlStr *w) {
    /* A `print` inside the `write` of a value had the buffer meanwhile: keep the bigger one. */
    if (fl_out_pool.data == NULL) { fl_out_pool = *w; }
    else if (w->cap > fl_out_pool.cap) { free(fl_out_pool.data); fl_out_pool = *w; }
    else free(w->data);
    fl_out_pool.len = 0;
}
void flint_out_print(FlStr *w, _Bool nl) {
    if (nl) flint_str_push(w, "\n", 1);
    fl_write(stdout, w->data, w->len);
    fl_out_give(w);
}
/* `eprint` / `eprintln`: the same to the standard error, after what was printed before. */
void flint_err_print(FlStr *w, _Bool nl) {
    if (nl) flint_str_push(w, "\n", 1);
    fl_write(stderr, w->data, w->len);
    fl_out_give(w);
}


void flint_runtime_error(const char *p, int64_t n, const char *at) {
    fl_writef(stderr, "runtime error: %.*s (at %s)\n", (int)n, p, at);
    fl_raise(p, n);
}

void flint_panic_text(const char *p, int64_t n, const char *at) {
    fl_writef(stderr, "runtime error: panic: %.*s (at %s)\n", (int)n, p, at);
    fl_raise(p, n);
}

int32_t flint_str_cmp(const char *a, int64_t an, const char *b, int64_t bn) {
    int64_t n = an < bn ? an : bn;
    int c = n > 0 ? memcmp(a, b, (size_t)n) : 0;
    if (c != 0) return c < 0 ? -1 : 1;
    return an < bn ? -1 : an > bn ? 1 : 0;
}

/* ----- std::sync: the lock of `Atomic<T>` values without atomic instructions ----- */

static volatile int flint_atomic_guard = 0;

void flint_atomic_lock(void) {
    while (__atomic_exchange_n(&flint_atomic_guard, 1, __ATOMIC_ACQUIRE)) {
    }
}

void flint_atomic_unlock(void) {
    __atomic_store_n(&flint_atomic_guard, 0, __ATOMIC_RELEASE);
}


/* ----- parse ----- */

static void trim(const char **p, int64_t *n) {
    while (*n > 0 && (**p == ' ' || **p == '\t' || **p == '\n' || **p == '\r' || **p == '\f' || **p == '\v')) { (*p)++; (*n)--; }
    while (*n > 0) {
        char c = (*p)[*n - 1];
        if (c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\f' || c == '\v') (*n)--; else break;
    }
}

/* 0 = ok, 1 = not a valid number, 2 = does not fit, 3 = negative for an unsigned type. */
int32_t flint_parse_int(const char *p, int64_t n, int32_t bits, _Bool is_signed, int64_t *out) {
    trim(&p, &n);
    int neg = n > 0 && p[0] == '-';
    const char *d = p; int64_t dn = n;
    if (dn > 0 && (d[0] == '+' || d[0] == '-')) { d++; dn--; }
    if (dn == 0) return 1;
    for (int64_t i = 0; i < dn; i++) if (d[i] < '0' || d[i] > '9') return 1;
    if (!is_signed && neg) return 3;
    uint64_t limit = is_signed ? ((uint64_t)1 << (bits - 1)) - (neg ? 0 : 1) : (bits >= 64 ? ~(uint64_t)0 : ((uint64_t)1 << bits) - 1);
    uint64_t v = 0;
    for (int64_t i = 0; i < dn; i++) {
        unsigned digit = (unsigned)(d[i] - '0');
        if (v > (limit - digit) / 10) return 2;
        v = v * 10 + digit;
    }
    *out = neg ? (int64_t)((uint64_t)0 - v) : (int64_t)v;
    return 0;
}

/* The same for 128 bits; `out` gets the two halves, the lower one first. */
int32_t flint_parse_int128(const char *p, int64_t n, _Bool is_signed, uint64_t *out) {
    trim(&p, &n);
    int neg = n > 0 && p[0] == '-';
    const char *d = p; int64_t dn = n;
    if (dn > 0 && (d[0] == '+' || d[0] == '-')) { d++; dn--; }
    if (dn == 0) return 1;
    for (int64_t i = 0; i < dn; i++) if (d[i] < '0' || d[i] > '9') return 1;
    if (!is_signed && neg) return 3;
    uint32_t w[4] = { 0, 0, 0, 0 };
    for (int64_t i = 0; i < dn; i++) {
        uint64_t c = (uint64_t)(d[i] - '0');
        for (int k = 0; k < 4; k++) { c += (uint64_t)w[k] * 10; w[k] = (uint32_t)c; c >>= 32; }
        if (c) return 2;
    }
    uint64_t lo = (uint64_t)w[1] << 32 | w[0], hi = (uint64_t)w[3] << 32 | w[2];
    if (is_signed && hi >> 63 && !(neg && hi << 1 == 0 && lo == 0)) return 2;
    if (neg) { lo = (uint64_t)0 - lo; hi = ~hi + (lo == 0); }
    out[0] = lo;
    out[1] = hi;
    return 0;
}

int32_t flint_parse_bool(const char *p, int64_t n, _Bool *out) {
    trim(&p, &n);
    if (n == 4 && memcmp(p, "true", 4) == 0) { *out = 1; return 0; }
    if (n == 5 && memcmp(p, "false", 5) == 0) { *out = 0; return 0; }
    return 1;
}

static int same_word(const char *p, int64_t n, const char *w) {
    if ((int64_t)strlen(w) != n) return 0;
    for (int64_t i = 0; i < n; i++) if ((p[i] | 0x20) != w[i]) return 0;
    return 1;
}

/* Like Rust's `parse::<f64>()`: digits with `.` and an exponent, `inf`, `infinity`, `nan`. */
int32_t flint_parse_float(const char *p, int64_t n, _Bool is_f32, double *out) {
    trim(&p, &n);
    const char *d = p; int64_t dn = n;
    if (dn > 0 && (d[0] == '+' || d[0] == '-')) { d++; dn--; }
    int word = same_word(d, dn, "inf") || same_word(d, dn, "infinity") || same_word(d, dn, "nan");
    if (!word) {
        int64_t i = 0, digits = 0;
        while (i < dn && d[i] >= '0' && d[i] <= '9') { i++; digits++; }
        if (i < dn && d[i] == '.') { i++; while (i < dn && d[i] >= '0' && d[i] <= '9') { i++; digits++; } }
        if (digits == 0) return 1;
        if (i < dn && (d[i] == 'e' || d[i] == 'E')) {
            i++;
            if (i < dn && (d[i] == '+' || d[i] == '-')) i++;
            int64_t e = 0;
            while (i < dn && d[i] >= '0' && d[i] <= '9') { i++; e++; }
            if (e == 0) return 1;
        }
        if (i != dn) return 1;
    }
    char *buf = flint_alloc(n + 1);
    memcpy(buf, p, (size_t)n); buf[n] = 0;
    double v = is_f32 ? (double)strtof(buf, NULL) : strtod(buf, NULL);
    free(buf);
    int alpha = 0;
    for (int64_t i = 0; i < n; i++) if ((p[i] | 0x20) >= 'a' && (p[i] | 0x20) <= 'z') alpha = 1;
    if (isinf(v) && !alpha) return 2;
    *out = v;
    return 0;
}

/* ---- std::term, std::time: the terminal and the clock ---- */
#ifdef _WIN32
#include <windows.h>
#include <conio.h>
static DWORD term_out_mode, term_in_mode;
static UINT term_cp;
static int term_on;
static void term_native_start(void) {
    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE), in = GetStdHandle(STD_INPUT_HANDLE);
    GetConsoleMode(out, &term_out_mode);
    GetConsoleMode(in, &term_in_mode);
    term_cp = GetConsoleOutputCP();
    SetConsoleMode(out, term_out_mode | 0x0004 /* ENABLE_VIRTUAL_TERMINAL_PROCESSING */);
    SetConsoleOutputCP(65001);
}
static void term_native_stop(void) {
    SetConsoleMode(GetStdHandle(STD_OUTPUT_HANDLE), term_out_mode);
    SetConsoleMode(GetStdHandle(STD_INPUT_HANDLE), term_in_mode);
    SetConsoleOutputCP(term_cp);
}
/* -1: no key; arrows 1001-1004 (up, down, left, right). */
int32_t flint_term_key(void) {
    if (!_kbhit()) return -1;
    int c = _getch();
    if (c == 0 || c == 224) {
        switch (_getch()) {
            case 72: return 1001;
            case 80: return 1002;
            case 75: return 1003;
            case 77: return 1004;
            default: return -1;
        }
    }
    return c;
}
/* The precise clock, in milliseconds (`GetTickCount64` moves only every 10 to 16 ms). */
int64_t flint_time_now(void) {
    LARGE_INTEGER f, c;
    QueryPerformanceFrequency(&f);
    QueryPerformanceCounter(&c);
    return c.QuadPart / f.QuadPart * 1000 + c.QuadPart % f.QuadPart * 1000 / f.QuadPart;
}
/* Never waits less than `ms`: `Sleep` may end a little early, then the rest is waited too. */
void flint_time_sleep(int32_t ms) {
    LARGE_INTEGER f, c;
    if (ms <= 0) return;
    QueryPerformanceFrequency(&f);
    QueryPerformanceCounter(&c);
    int64_t end = c.QuadPart + (ms * f.QuadPart + 999) / 1000;
    for (;;) {
        int64_t left = end - c.QuadPart;
        if (left <= 0) return;
        Sleep((DWORD)((left * 1000 + f.QuadPart - 1) / f.QuadPart));
        QueryPerformanceCounter(&c);
    }
}
/* Threads (Win32): the start function and its argument travel in a small block. */
typedef struct { void (*f)(void *); void *arg; FlCapture *out; } FlThreadStart;
static DWORD WINAPI thread_start(LPVOID p) {
    FlThreadStart s = *(FlThreadStart *)p;
    free(p);
    fl_capture = s.out;
    s.f(s.arg);
    fl_capture = NULL;
    flint_capture_free(s.out);
    return 0;
}
uint64_t flint_thread_spawn(void (*f)(void *), void *arg) {
    FlThreadStart *s = malloc(sizeof *s);
    if (!s) return 0;
    s->f = f;
    s->arg = arg;
    s->out = fl_capture;
    if (s->out) __atomic_add_fetch(&s->out->users, 1, __ATOMIC_RELAXED);
    HANDLE h = CreateThread(NULL, 0, thread_start, s, 0, NULL);
    if (!h) { flint_capture_free(s->out); free(s); return 0; }
    return (uint64_t)(uintptr_t)h;
}
void flint_thread_join(uint64_t h) {
    WaitForSingleObject((HANDLE)(uintptr_t)h, INFINITE);
    CloseHandle((HANDLE)(uintptr_t)h);
}
void flint_thread_detach(uint64_t h) { CloseHandle((HANDLE)(uintptr_t)h); }
void flint_thread_yield(void) { SwitchToThread(); }
#else
#include <termios.h>
#include <unistd.h>
#include <signal.h>
#include <time.h>
static struct termios term_saved;
static int term_on, term_has_saved;
static void term_native_start(void) {
    if (tcgetattr(0, &term_saved) == 0) {
        struct termios t = term_saved;
        term_has_saved = 1;
        t.c_lflag &= ~(tcflag_t)(ICANON | ECHO);
        t.c_cc[VMIN] = 0;
        t.c_cc[VTIME] = 0;
        tcsetattr(0, TCSANOW, &t);
    }
}
static void term_native_stop(void) {
    if (term_has_saved) tcsetattr(0, TCSANOW, &term_saved);
}
static int term_byte(void) {
    unsigned char c;
    return read(0, &c, 1) == 1 ? c : -1;
}
int32_t flint_term_key(void) {
    int c = term_byte();
    if (c != 27) return c;
    int b = term_byte();
    if (b != '[' && b != 'O') return 27;
    switch (term_byte()) {
        case 'A': return 1001;
        case 'B': return 1002;
        case 'D': return 1003;
        case 'C': return 1004;
        default: return -1;
    }
}
void flint_time_sleep(int32_t ms) {
    if (ms <= 0) return;
    struct timespec ts = { ms / 1000, (long)(ms % 1000) * 1000000L };
    while (nanosleep(&ts, &ts) != 0) {}
}
int64_t flint_time_now(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}
/* Threads (POSIX): the start function and its argument travel in a small block. */
#include <pthread.h>
#include <sched.h>
typedef struct { void (*f)(void *); void *arg; FlCapture *out; } FlThreadStart;
static void *thread_start(void *p) {
    FlThreadStart s = *(FlThreadStart *)p;
    free(p);
    fl_capture = s.out;
    s.f(s.arg);
    fl_capture = NULL;
    flint_capture_free(s.out);
    return NULL;
}
uint64_t flint_thread_spawn(void (*f)(void *), void *arg) {
    FlThreadStart *s = malloc(sizeof *s);
    if (!s) return 0;
    s->f = f;
    s->arg = arg;
    s->out = fl_capture;
    if (s->out) __atomic_add_fetch(&s->out->users, 1, __ATOMIC_RELAXED);
    pthread_t t;
    if (pthread_create(&t, NULL, thread_start, s) != 0) { flint_capture_free(s->out); free(s); return 0; }
    /* A handle is never 0 (0 means the thread did not start). */
    pthread_t *h = malloc(sizeof *h);
    if (!h) { pthread_join(t, NULL); return 0; }
    *h = t;
    return (uint64_t)(uintptr_t)h;
}
void flint_thread_join(uint64_t h) {
    pthread_t *t = (pthread_t *)(uintptr_t)h;
    pthread_join(*t, NULL);
    free(t);
}
void flint_thread_detach(uint64_t h) {
    pthread_t *t = (pthread_t *)(uintptr_t)h;
    pthread_detach(*t);
    free(t);
}
void flint_thread_yield(void) { sched_yield(); }
#endif
/* Waiting for a value to change (what locks, condition variables and channels are made
   of): `flint_thread_wait` sleeps while `*p == expected`, at most `ms` milliseconds
   (forever when negative); false when the time ran out. It may also wake up for nothing. */
#if defined(_WIN32)
WINBASEAPI BOOL WINAPI WaitOnAddress(volatile VOID *, PVOID, SIZE_T, DWORD);
WINBASEAPI VOID WINAPI WakeByAddressSingle(PVOID);
WINBASEAPI VOID WINAPI WakeByAddressAll(PVOID);
_Bool flint_thread_wait(const uint32_t *p, uint32_t expected, int64_t ms) {
    DWORD t = ms < 0 ? INFINITE : ms >= 0xFFFFFFFF ? 0xFFFFFFFE : (DWORD)ms;
    return WaitOnAddress((volatile VOID *)p, &expected, sizeof expected, t) || GetLastError() != ERROR_TIMEOUT;
}
void flint_thread_wake(const uint32_t *p, _Bool all) {
    if (all) WakeByAddressAll((PVOID)p); else WakeByAddressSingle((PVOID)p);
}
#elif defined(__linux__)
#include <errno.h>
#include <limits.h>
#include <linux/futex.h>
#include <sys/syscall.h>
extern long syscall(long, ...);
_Bool flint_thread_wait(const uint32_t *p, uint32_t expected, int64_t ms) {
    struct timespec ts = { ms / 1000, (long)(ms % 1000) * 1000000L };
    return syscall(SYS_futex, p, FUTEX_WAIT | FUTEX_PRIVATE_FLAG, expected, ms < 0 ? NULL : &ts, NULL, 0) == 0 || errno != ETIMEDOUT;
}
void flint_thread_wake(const uint32_t *p, _Bool all) {
    syscall(SYS_futex, p, FUTEX_WAKE | FUTEX_PRIVATE_FLAG, all ? INT_MAX : 1, NULL, NULL, 0);
}
#elif defined(__APPLE__)
#include <errno.h>
extern int __ulock_wait(uint32_t op, void *p, uint64_t value, uint32_t us);
extern int __ulock_wake(uint32_t op, void *p, uint64_t value);
_Bool flint_thread_wait(const uint32_t *p, uint32_t expected, int64_t ms) {
    /* At most about an hour at once; longer waits are asked for again. */
    uint32_t us = ms < 0 ? 0 : ms == 0 ? 1 : ms > 4000000 ? 4000000000u : (uint32_t)ms * 1000u;
    return __ulock_wait(1, (void *)p, expected, us) >= 0 || errno != ETIMEDOUT || ms > 4000000;
}
void flint_thread_wake(const uint32_t *p, _Bool all) { __ulock_wake(all ? 0x101 : 1, (void *)p, 0); }
#else
_Bool flint_thread_wait(const uint32_t *p, uint32_t expected, int64_t ms) {
    int64_t end = flint_time_now() + ms;
    while (__atomic_load_n(p, __ATOMIC_SEQ_CST) == expected) {
        if (ms >= 0 && flint_time_now() >= end) return 0;
        flint_thread_yield();
    }
    return 1;
}
void flint_thread_wake(const uint32_t *p, _Bool all) { (void)p; (void)all; }
#endif
/* A number no other running thread has. */
uint64_t flint_thread_id(void) { static _Thread_local char here; return (uint64_t)(uintptr_t)&here; }
/* Whether this thread is cleaning up after a panic. */
_Bool flint_thread_panicking(void) { return fl_panicking; }
void flint_term_stop(void) {
    if (!term_on) return;
    term_on = 0;
    fputs("\x1b[0m\x1b[?25h", stdout);
    fflush(stdout);
    term_native_stop();
}
#ifndef _WIN32
static void term_signal(int sig) { flint_term_stop(); signal(sig, SIG_DFL); raise(sig); }
#endif
void flint_term_start(void) {
    if (term_on) return;
    term_on = 1;
    term_native_start();
    atexit(flint_term_stop);
#ifndef _WIN32
    signal(SIGINT, term_signal);
    signal(SIGTERM, term_signal);
#endif
    fputs("\x1b[?25l", stdout);
}
void flint_term_write(const char *p, int64_t n) { fwrite(p, 1, (size_t)n, stdout); }
void flint_term_flush(void) { fflush(stdout); }
void flint_term_clear(void) { fputs("\x1b[2J\x1b[H", stdout); }
void flint_term_move(int32_t col, int32_t row) { printf("\x1b[%d;%dH", row + 1, col + 1); }
void flint_term_cursor(_Bool visible) { fputs(visible ? "\x1b[?25h" : "\x1b[?25l", stdout); }
/* Colors: 0 = the terminal's own, 1-8 = black..white, 9-16 = bright black..bright white. */
void flint_term_color(int32_t fg, int32_t bg) {
    fputs("\x1b[0m", stdout);
    if (fg > 0) printf("\x1b[%dm", fg <= 8 ? 29 + fg : 81 + fg);
    if (bg > 0) printf("\x1b[%dm", bg <= 8 ? 39 + bg : 91 + bg);
}
/* ---- std::fs, std::time::SystemTime: files, folders and the system clock ----
   Paths come as UTF-8 bytes and their length. Results: a number >= 0, or
   minus the system's error code (errno / GetLastError). */
#ifdef _WIN32
static wchar_t *fl_wpath(const uint8_t *p, int64_t n) {
    if (memchr(p, 0, (size_t)n)) return NULL;
    int w = n ? MultiByteToWideChar(CP_UTF8, 0, (const char *)p, (int)n, NULL, 0) : 0;
    wchar_t *s = malloc(((size_t)w + 1) * sizeof(wchar_t));
    if (!s) return NULL;
    if (w) MultiByteToWideChar(CP_UTF8, 0, (const char *)p, (int)n, s, w);
    s[w] = 0;
    return s;
}
#define FL_BADPATH 123 /* ERROR_INVALID_NAME */
static int64_t fl_err(void) { DWORD e = GetLastError(); return -(int64_t)(e ? e : 1); }
int32_t flint_os_windows(void) { return 1; }
/* ---- std::env ---- The answers are UTF-8 bytes; the result is their number,
   also when `cap` is too small (then nothing is written), or -1: there is none. */
/* The start of the program. What is written goes out as it is, as in Rust:
   without this, C would write every `\n` as `\r\n`. */
void flint_env_start(int32_t argc, char **argv) {
    (void)argc; (void)argv;
    _setmode(_fileno(stdout), _O_BINARY);
    _setmode(_fileno(stderr), _O_BINARY);
}
/* What is not valid UTF-16 gives the byte 0xFF, which is not valid UTF-8 either. */
static int64_t fl_env_out(const wchar_t *w, int64_t n, uint8_t *buf, int64_t cap) {
    if (n == 0) return 0;
    int len = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, w, (int)n, NULL, 0, NULL, NULL);
    if (len <= 0) {
        if (cap > 0) buf[0] = 0xFF;
        return 1;
    }
    if (len <= cap) WideCharToMultiByte(CP_UTF8, 0, w, (int)n, (char *)buf, (int)cap, NULL, NULL);
    return len;
}
/* The arguments are split like in Rust and the C library of Microsoft: `\` is special only before `"`. */
static int fl_only_name;
int64_t flint_env_arg(int64_t want, uint8_t *buf, int64_t cap) {
    if (fl_only_name && want > 0) return -1;
    const wchar_t *s = GetCommandLineW();
    wchar_t *out = malloc((wcslen(s) + 1) * sizeof(wchar_t));
    if (!out) return -1;
    int64_t at = 0, n = 0, r = -1;
    int quoted = 0;
    for (; *s && (quoted || (*s != ' ' && *s != '\t')); s++) {
        if (*s == '"') quoted = !quoted;
        else out[n++] = *s;
    }
    while (at < want) {
        while (*s == ' ' || *s == '\t') s++;
        if (!*s) break;
        at++;
        n = 0;
        quoted = 0;
        while (*s && (quoted || (*s != ' ' && *s != '\t'))) {
            size_t slashes = 0;
            while (*s == '\\') { slashes++; s++; }
            if (*s == '"') {
                for (size_t i = 0; i < slashes / 2; i++) out[n++] = '\\';
                if (slashes % 2) out[n++] = '"';
                else if (quoted && s[1] == '"') { out[n++] = '"'; s++; }
                else quoted = !quoted;
                s++;
            } else {
                for (size_t i = 0; i < slashes; i++) out[n++] = '\\';
                if (*s && (quoted || (*s != ' ' && *s != '\t'))) out[n++] = *s++;
            }
        }
    }
    if (at == want) r = fl_env_out(out, n, buf, cap);
    free(out);
    return r;
}
int64_t flint_env_var(const uint8_t *name, int64_t n, uint8_t *buf, int64_t cap) {
    wchar_t *w = fl_wpath(name, n);
    if (!w) return -1;
    int64_t r = -1;
    DWORD room = 256;
    for (;;) {
        wchar_t *v = malloc(room * sizeof(wchar_t));
        if (!v) break;
        SetLastError(0);
        DWORD len = GetEnvironmentVariableW(w, v, room);
        if (len < room && (len > 0 || GetLastError() == 0)) r = fl_env_out(v, len, buf, cap);
        free(v);
        if (len < room) break;
        room = len + 1;
    }
    free(w);
    return r;
}
/* Every `NAME=value`, each with a 0 byte after it. */
int64_t flint_env_all(uint8_t *buf, int64_t cap) {
    wchar_t *all = GetEnvironmentStringsW();
    int64_t total = 0;
    if (!all) return 0;
    for (const wchar_t *e = all; *e; e += wcslen(e) + 1) {
        int64_t left = total < cap ? cap - total : 0;
        total += fl_env_out(e, (int64_t)wcslen(e), left ? buf + total : NULL, left);
        if (total < cap) buf[total] = 0;
        total++;
    }
    FreeEnvironmentStringsW(all);
    return total;
}
static int32_t fl_env_put(const uint8_t *name, int64_t n, const uint8_t *value, int64_t m) {
    wchar_t *w = fl_wpath(name, n), *v = value ? fl_wpath(value, m) : NULL;
    int32_t r = 1;
    if (w && (v || !value)) {
        r = SetEnvironmentVariableW(w, v) ? 0 : (int32_t)GetLastError();
        if (!value && r == ERROR_ENVVAR_NOT_FOUND) r = 0;
    }
    free(w);
    free(v);
    return r;
}
int32_t flint_env_set(const uint8_t *name, int64_t n, const uint8_t *value, int64_t m) { return fl_env_put(name, n, value, m); }
int32_t flint_env_remove(const uint8_t *name, int64_t n) { return fl_env_put(name, n, NULL, 0); }
int64_t flint_fs_open(const uint8_t *p, int64_t n, int32_t flags) {
    wchar_t *w = fl_wpath(p, n);
    if (!w) return -FL_BADPATH;
    int rd = flags & 1, wr = flags & 2, ap = flags & 4, tr = flags & 8, cr = flags & 16, cn = flags & 32;
    DWORD access = 0;
    if (rd) access |= GENERIC_READ;
    if (wr) access |= GENERIC_WRITE;
    if (ap) access |= (FILE_GENERIC_WRITE & ~FILE_WRITE_DATA);
    DWORD disp = cn ? CREATE_NEW : cr ? (tr ? CREATE_ALWAYS : OPEN_ALWAYS) : tr ? TRUNCATE_EXISTING : OPEN_EXISTING;
    HANDLE h = CreateFileW(w, access, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL, disp,
                           FILE_ATTRIBUTE_NORMAL | FILE_FLAG_BACKUP_SEMANTICS, NULL);
    free(w);
    if (h == INVALID_HANDLE_VALUE) return fl_err();
    return (int64_t)(intptr_t)h;
}
int64_t flint_fs_read(int64_t h, uint8_t *buf, int64_t n) {
    DWORD got = 0;
    if (n > 0x40000000) n = 0x40000000;
    if (!ReadFile((HANDLE)(intptr_t)h, buf, (DWORD)n, &got, NULL)) {
        if (GetLastError() == ERROR_BROKEN_PIPE || GetLastError() == ERROR_HANDLE_EOF) return 0;
        return fl_err();
    }
    return got;
}
int64_t flint_fs_write(int64_t h, const uint8_t *buf, int64_t n) {
    DWORD put = 0;
    if (n > 0x40000000) n = 0x40000000;
    if (!WriteFile((HANDLE)(intptr_t)h, buf, (DWORD)n, &put, NULL)) return fl_err();
    return put;
}
int64_t flint_fs_seek(int64_t h, int64_t off, int32_t whence) {
    LARGE_INTEGER d, now;
    d.QuadPart = off;
    DWORD m = whence == 0 ? FILE_BEGIN : whence == 1 ? FILE_CURRENT : FILE_END;
    if (!SetFilePointerEx((HANDLE)(intptr_t)h, d, &now, m)) return fl_err();
    return now.QuadPart;
}
int32_t flint_fs_close(int64_t h) { return CloseHandle((HANDLE)(intptr_t)h) ? 0 : (int32_t)GetLastError(); }
int32_t flint_fs_sync(int64_t h) { return FlushFileBuffers((HANDLE)(intptr_t)h) ? 0 : (int32_t)GetLastError(); }
int32_t flint_fs_set_len(int64_t h, int64_t len) {
    FILE_END_OF_FILE_INFO info;
    info.EndOfFile.QuadPart = len;
    return SetFileInformationByHandle((HANDLE)(intptr_t)h, FileEndOfFileInfo, &info, sizeof info) ? 0 : (int32_t)GetLastError();
}
static void fl_filetime(FILETIME t, int64_t *out) {
    uint64_t v = ((uint64_t)t.dwHighDateTime << 32) | t.dwLowDateTime;
    int64_t s = (int64_t)(v / 10000000ULL) - 11644473600LL;
    out[2] = s;
    out[3] = (int64_t)((v % 10000000ULL) * 100);
}
/* out: [kind (0 file, 1 folder, 2 link, 3 other), length, seconds, nanoseconds + 2^32 * read-only] */
int32_t flint_fs_fstat(int64_t h, int64_t *out) {
    BY_HANDLE_FILE_INFORMATION i;
    if (!GetFileInformationByHandle((HANDLE)(intptr_t)h, &i)) return (int32_t)GetLastError();
    out[0] = (i.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) ? 2 : (i.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) ? 1 : 0;
    out[1] = (int64_t)(((uint64_t)i.nFileSizeHigh << 32) | i.nFileSizeLow);
    fl_filetime(i.ftLastWriteTime, out);
    if (i.dwFileAttributes & FILE_ATTRIBUTE_READONLY) out[3] |= (int64_t)1 << 32;
    return 0;
}
int32_t flint_fs_stat(const uint8_t *p, int64_t n, int32_t follow, int64_t *out) {
    wchar_t *w = fl_wpath(p, n);
    if (!w) return FL_BADPATH;
    HANDLE h = CreateFileW(w, FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL, OPEN_EXISTING,
                           FILE_FLAG_BACKUP_SEMANTICS | (follow ? 0 : FILE_FLAG_OPEN_REPARSE_POINT), NULL);
    free(w);
    if (h == INVALID_HANDLE_VALUE) return (int32_t)GetLastError();
    int32_t r = flint_fs_fstat((int64_t)(intptr_t)h, out);
    if (follow && r == 0 && out[0] == 2) out[0] = 0;
    CloseHandle(h);
    return r;
}
int32_t flint_fs_mkdir(const uint8_t *p, int64_t n) {
    wchar_t *w = fl_wpath(p, n);
    if (!w) return FL_BADPATH;
    BOOL ok = CreateDirectoryW(w, NULL);
    free(w);
    return ok ? 0 : (int32_t)GetLastError();
}
int32_t flint_fs_rmdir(const uint8_t *p, int64_t n) {
    wchar_t *w = fl_wpath(p, n);
    if (!w) return FL_BADPATH;
    BOOL ok = RemoveDirectoryW(w);
    free(w);
    return ok ? 0 : (int32_t)GetLastError();
}
int32_t flint_fs_unlink(const uint8_t *p, int64_t n) {
    wchar_t *w = fl_wpath(p, n);
    if (!w) return FL_BADPATH;
    BOOL ok = DeleteFileW(w);
    free(w);
    return ok ? 0 : (int32_t)GetLastError();
}
int32_t flint_fs_rename(const uint8_t *p, int64_t n, const uint8_t *q, int64_t m) {
    wchar_t *a = fl_wpath(p, n), *b = fl_wpath(q, m);
    if (!a || !b) { free(a); free(b); return FL_BADPATH; }
    BOOL ok = MoveFileExW(a, b, MOVEFILE_REPLACE_EXISTING);
    free(a); free(b);
    return ok ? 0 : (int32_t)GetLastError();
}
typedef struct { HANDLE h; WIN32_FIND_DATAW d; int pending; } FlDir;
int64_t flint_fs_opendir(const uint8_t *p, int64_t n) {
    uint8_t *pat = malloc((size_t)n + 3);
    if (!pat) return -8;
    memcpy(pat, p, (size_t)n);
    int64_t k = n;
    if (k > 0 && pat[k - 1] != '/' && pat[k - 1] != '\\') pat[k++] = '\\';
    pat[k++] = '*';
    wchar_t *w = fl_wpath(pat, k);
    free(pat);
    if (!w) return -FL_BADPATH;
    FlDir *d = malloc(sizeof *d);
    if (!d) { free(w); return -8; }
    d->h = FindFirstFileExW(w, FindExInfoBasic, &d->d, FindExSearchNameMatch, NULL, 0);
    free(w);
    if (d->h == INVALID_HANDLE_VALUE) { int64_t e = fl_err(); free(d); return e; }
    d->pending = 1;
    return (int64_t)(intptr_t)d;
}
/* The next entry: the length of its name (put into buf), 0 at the end, or -error. kind: as in fstat. */
int64_t flint_fs_readdir(int64_t dh, uint8_t *buf, int64_t cap, int64_t *kind) {
    FlDir *d = (FlDir *)(intptr_t)dh;
    for (;;) {
        if (!d->pending) {
            if (!FindNextFileW(d->h, &d->d)) {
                if (GetLastError() == ERROR_NO_MORE_FILES) return 0;
                return fl_err();
            }
        }
        d->pending = 0;
        const wchar_t *nm = d->d.cFileName;
        if ((nm[0] == '.' && nm[1] == 0) || (nm[0] == '.' && nm[1] == '.' && nm[2] == 0)) continue;
        int len = WideCharToMultiByte(CP_UTF8, 0, nm, -1, (char *)buf, (int)cap, NULL, NULL);
        if (len <= 0) return fl_err();
        DWORD a = d->d.dwFileAttributes;
        *kind = (a & FILE_ATTRIBUTE_REPARSE_POINT) ? 2 : (a & FILE_ATTRIBUTE_DIRECTORY) ? 1 : 0;
        return len - 1;
    }
}
void flint_fs_closedir(int64_t dh) {
    FlDir *d = (FlDir *)(intptr_t)dh;
    FindClose(d->h);
    free(d);
}
/* The kind of error (the order of std::io::ErrorKind) for a system error code. */
int32_t flint_fs_kind(int32_t c) {
    switch (c) {
        case 2: case 3: case 15: case 161: return 0;
        case 5: case 32: case 33: return 1;
        case 80: case 183: return 2;
        case 267: return 3;
        case 145: return 5;
        case 19: return 6;
        case 39: case 112: return 7;
        case 87: case 123: return 8;
        case 50: case 120: return 13;
        case WSAEACCES: return 1;
        case WSAEINVAL: return 8;
        case WSAECONNREFUSED: return 15;
        case WSAECONNRESET: return 16;
        case WSAEHOSTUNREACH: return 17;
        case WSAENETUNREACH: return 18;
        case WSAECONNABORTED: return 19;
        case WSAENOTCONN: return 20;
        case WSAEADDRINUSE: return 21;
        case WSAEADDRNOTAVAIL: return 22;
        case WSAENETDOWN: return 23;
        case ERROR_BROKEN_PIPE: case ERROR_NO_DATA: return 24;
        case WSAEWOULDBLOCK: return 25;
        case WSAETIMEDOUT: case ERROR_SEM_TIMEOUT: case WAIT_TIMEOUT: return 26;
        default: return 14;
    }
}
/* The system's text for an error code (UTF-8): its length. */
int64_t flint_fs_error_text(int32_t c, uint8_t *buf, int64_t cap) {
    wchar_t w[512];
    DWORD n = FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS, NULL, (DWORD)c, 0, w, 512, NULL);
    while (n > 0 && (w[n - 1] == '\r' || w[n - 1] == '\n' || w[n - 1] == ' ' || w[n - 1] == '.')) n--;
    if (n == 0) return 0;
    int len = WideCharToMultiByte(CP_UTF8, 0, w, (int)n, (char *)buf, (int)cap, NULL, NULL);
    return len > 0 ? len : 0;
}
/* out: [seconds since 1970-01-01 UTC, nanoseconds] */
void flint_time_system(int64_t *out) {
    FILETIME t;
    GetSystemTimePreciseAsFileTime(&t);
    int64_t tmp[4];
    fl_filetime(t, tmp);
    out[0] = tmp[2];
    out[1] = tmp[3];
}
#else
#include <errno.h>
#include <fcntl.h>
#include <dirent.h>
#include <sys/stat.h>
static char *fl_cpath(const uint8_t *p, int64_t n) {
    if (memchr(p, 0, (size_t)n)) return NULL;
    char *s = malloc((size_t)n + 1);
    if (!s) return NULL;
    memcpy(s, p, (size_t)n);
    s[n] = 0;
    return s;
}
int32_t flint_os_windows(void) { return 0; }
/* ---- std::env ---- (see the Windows part) */
extern char **environ;
static int32_t fl_argc;
static char **fl_argv;
void flint_env_start(int32_t argc, char **argv) { fl_argc = argc; fl_argv = argv; }
static int64_t fl_env_out(const char *s, uint8_t *buf, int64_t cap) {
    int64_t n = (int64_t)strlen(s);
    if (n <= cap) memcpy(buf, s, (size_t)n);
    return n;
}
int64_t flint_env_arg(int64_t want, uint8_t *buf, int64_t cap) {
    return want < fl_argc ? fl_env_out(fl_argv[want], buf, cap) : -1;
}
int64_t flint_env_var(const uint8_t *name, int64_t n, uint8_t *buf, int64_t cap) {
    char *s = fl_cpath(name, n);
    const char *v = s ? getenv(s) : NULL;
    free(s);
    return v ? fl_env_out(v, buf, cap) : -1;
}
int64_t flint_env_all(uint8_t *buf, int64_t cap) {
    int64_t total = 0;
    for (char **e = environ; e && *e; e++) {
        int64_t n = (int64_t)strlen(*e) + 1;
        if (n == 1) continue;
        if (total + n <= cap) memcpy(buf + total, *e, (size_t)n);
        total += n;
    }
    return total;
}
int32_t flint_env_set(const uint8_t *name, int64_t n, const uint8_t *value, int64_t m) {
    char *s = fl_cpath(name, n), *v = fl_cpath(value, m);
    int32_t r = s && v ? (setenv(s, v, 1) == 0 ? 0 : errno) : 1;
    free(s);
    free(v);
    return r;
}
int32_t flint_env_remove(const uint8_t *name, int64_t n) {
    char *s = fl_cpath(name, n);
    int32_t r = s ? (unsetenv(s) == 0 ? 0 : errno) : 1;
    free(s);
    return r;
}
int64_t flint_fs_open(const uint8_t *p, int64_t n, int32_t flags) {
    char *s = fl_cpath(p, n);
    if (!s) return -EINVAL;
    int rd = flags & 1, wr = (flags & 2) || (flags & 4);
    int f = (rd && wr) ? O_RDWR : wr ? O_WRONLY : O_RDONLY;
    if (flags & 4) f |= O_APPEND;
    if (flags & 8) f |= O_TRUNC;
    if (flags & 32) f |= O_CREAT | O_EXCL;
    else if (flags & 16) f |= O_CREAT;
#ifdef O_CLOEXEC
    f |= O_CLOEXEC;
#endif
    int fd;
    do { fd = open(s, f, 0666); } while (fd < 0 && errno == EINTR);
    int e = errno;
    free(s);
    return fd < 0 ? -(int64_t)e : fd;
}
int64_t flint_fs_read(int64_t h, uint8_t *buf, int64_t n) {
    ssize_t r;
    if (n > 0x40000000) n = 0x40000000;
    do { r = read((int)h, buf, (size_t)n); } while (r < 0 && errno == EINTR);
    return r < 0 ? -(int64_t)errno : r;
}
int64_t flint_fs_write(int64_t h, const uint8_t *buf, int64_t n) {
    ssize_t r;
    if (n > 0x40000000) n = 0x40000000;
    do { r = write((int)h, buf, (size_t)n); } while (r < 0 && errno == EINTR);
    return r < 0 ? -(int64_t)errno : r;
}
int64_t flint_fs_seek(int64_t h, int64_t off, int32_t whence) {
    off_t r = lseek((int)h, (off_t)off, whence == 0 ? SEEK_SET : whence == 1 ? SEEK_CUR : SEEK_END);
    return r < 0 ? -(int64_t)errno : (int64_t)r;
}
int32_t flint_fs_close(int64_t h) { return close((int)h) == 0 ? 0 : errno; }
int32_t flint_fs_sync(int64_t h) { return fsync((int)h) == 0 ? 0 : errno; }
int32_t flint_fs_set_len(int64_t h, int64_t len) { return ftruncate((int)h, (off_t)len) == 0 ? 0 : errno; }
static void fl_stat_out(const struct stat *st, int64_t *out) {
    out[0] = S_ISLNK(st->st_mode) ? 2 : S_ISDIR(st->st_mode) ? 1 : S_ISREG(st->st_mode) ? 0 : 3;
    out[1] = (int64_t)st->st_size;
#ifdef __APPLE__
    out[2] = (int64_t)st->st_mtimespec.tv_sec;
    out[3] = (int64_t)st->st_mtimespec.tv_nsec;
#else
    out[2] = (int64_t)st->st_mtim.tv_sec;
    out[3] = (int64_t)st->st_mtim.tv_nsec;
#endif
    if ((st->st_mode & 0222) == 0) out[3] |= (int64_t)1 << 32;
}
int32_t flint_fs_fstat(int64_t h, int64_t *out) {
    struct stat st;
    if (fstat((int)h, &st) != 0) return errno;
    fl_stat_out(&st, out);
    return 0;
}
int32_t flint_fs_stat(const uint8_t *p, int64_t n, int32_t follow, int64_t *out) {
    char *s = fl_cpath(p, n);
    if (!s) return EINVAL;
    struct stat st;
    int r = follow ? stat(s, &st) : lstat(s, &st);
    int e = errno;
    free(s);
    if (r != 0) return e;
    fl_stat_out(&st, out);
    return 0;
}
int32_t flint_fs_mkdir(const uint8_t *p, int64_t n) {
    char *s = fl_cpath(p, n);
    if (!s) return EINVAL;
    int r = mkdir(s, 0777), e = errno;
    free(s);
    return r == 0 ? 0 : e;
}
int32_t flint_fs_rmdir(const uint8_t *p, int64_t n) {
    char *s = fl_cpath(p, n);
    if (!s) return EINVAL;
    int r = rmdir(s), e = errno;
    free(s);
    return r == 0 ? 0 : e;
}
int32_t flint_fs_unlink(const uint8_t *p, int64_t n) {
    char *s = fl_cpath(p, n);
    if (!s) return EINVAL;
    int r = unlink(s), e = errno;
    free(s);
    return r == 0 ? 0 : e;
}
int32_t flint_fs_rename(const uint8_t *p, int64_t n, const uint8_t *q, int64_t m) {
    char *a = fl_cpath(p, n), *b = fl_cpath(q, m);
    if (!a || !b) { free(a); free(b); return EINVAL; }
    int r = rename(a, b), e = errno;
    free(a); free(b);
    return r == 0 ? 0 : e;
}
typedef struct { DIR *d; char *path; } FlDir;
int64_t flint_fs_opendir(const uint8_t *p, int64_t n) {
    char *s = fl_cpath(p, n);
    if (!s) return -EINVAL;
    DIR *d = opendir(s);
    if (!d) { int e = errno; free(s); return -(int64_t)e; }
    FlDir *fd = malloc(sizeof *fd);
    if (!fd) { closedir(d); free(s); return -ENOMEM; }
    fd->d = d;
    fd->path = s;
    return (int64_t)(intptr_t)fd;
}
/* The next entry: the length of its name (put into buf), 0 at the end, or -error. kind: as in fstat. */
int64_t flint_fs_readdir(int64_t dh, uint8_t *buf, int64_t cap, int64_t *kind) {
    FlDir *fd = (FlDir *)(intptr_t)dh;
    for (;;) {
        errno = 0;
        struct dirent *e = readdir(fd->d);
        if (!e) return errno ? -(int64_t)errno : 0;
        const char *nm = e->d_name;
        if ((nm[0] == '.' && nm[1] == 0) || (nm[0] == '.' && nm[1] == '.' && nm[2] == 0)) continue;
        size_t len = strlen(nm);
        if ((int64_t)len > cap) return -ENAMETOOLONG;
        memcpy(buf, nm, len);
        int k = -1;
#ifdef DT_DIR
        if (e->d_type == DT_DIR) k = 1;
        else if (e->d_type == DT_LNK) k = 2;
        else if (e->d_type == DT_REG) k = 0;
        else if (e->d_type != DT_UNKNOWN) k = 3;
#endif
        if (k < 0) {
            size_t pl = strlen(fd->path);
            char *full = malloc(pl + len + 2);
            struct stat st;
            k = 3;
            if (full) {
                memcpy(full, fd->path, pl);
                full[pl] = '/';
                memcpy(full + pl + 1, nm, len + 1);
                if (lstat(full, &st) == 0) k = S_ISLNK(st.st_mode) ? 2 : S_ISDIR(st.st_mode) ? 1 : S_ISREG(st.st_mode) ? 0 : 3;
                free(full);
            }
        }
        *kind = k;
        return (int64_t)len;
    }
}
void flint_fs_closedir(int64_t dh) {
    FlDir *fd = (FlDir *)(intptr_t)dh;
    closedir(fd->d);
    free(fd->path);
    free(fd);
}
int32_t flint_fs_kind(int32_t c) {
    switch (c) {
        case ENOENT: return 0;
        case EACCES: case EPERM: return 1;
        case EEXIST: return 2;
        case ENOTDIR: return 3;
        case EISDIR: return 4;
        case ENOTEMPTY: return 5;
        case EROFS: return 6;
        case ENOSPC: return 7;
        case EINVAL: case ENAMETOOLONG: return 8;
        case EINTR: return 12;
        case ENOSYS: return 13;
        case ECONNREFUSED: return 15;
        case ECONNRESET: return 16;
        case EHOSTUNREACH: return 17;
        case ENETUNREACH: return 18;
        case ECONNABORTED: return 19;
        case ENOTCONN: return 20;
        case EADDRINUSE: return 21;
        case EADDRNOTAVAIL: return 22;
        case ENETDOWN: return 23;
        case EPIPE: return 24;
        case EAGAIN: return 25;
        case ETIMEDOUT: return 26;
        default: return 14;
    }
}
int64_t flint_fs_error_text(int32_t c, uint8_t *buf, int64_t cap) {
    const char *s = strerror(c);
    size_t n = strlen(s);
    if ((int64_t)n > cap) {
        n = (size_t)cap;
        while (n > 0 && ((uint8_t)s[n] & 0xC0) == 0x80) n--;
    }
    memcpy(buf, s, n);
    return (int64_t)n;
}
void flint_time_system(int64_t *out) {
    struct timespec t;
    clock_gettime(CLOCK_REALTIME, &t);
    out[0] = (int64_t)t.tv_sec;
    out[1] = (int64_t)t.tv_nsec;
}
#endif
/* ---- std::net: TCP and UDP sockets ----
   An address travels as 28 bytes: 4 or 6, 0, the port (2 bytes, high first),
   the IP address (4 or 16 bytes), from byte 20 the flow info and the scope id
   (4 bytes each, high first). Results: a number >= 0, or minus the system's
   error code (errno / WSAGetLastError). */
#ifdef _WIN32
typedef SOCKET FlSock;
#define FL_NOSOCK INVALID_SOCKET
#define FL_SEND_FLAGS 0
#define FL_NET_INTR WSAEINTR
#define FL_OPT(p) ((const char *)(p))
#define FL_OPT_OUT(p) ((char *)(p))
static INIT_ONCE net_once = INIT_ONCE_STATIC_INIT;
static BOOL CALLBACK net_start(PINIT_ONCE once, PVOID arg, PVOID *ctx) {
    (void)once; (void)arg; (void)ctx;
    WSADATA d;
    return WSAStartup(MAKEWORD(2, 2), &d) == 0;
}
static int net_error(void) { int e = WSAGetLastError(); return e ? e : WSAEINVAL; }
static void net_close(FlSock s) { closesocket(s); }
static int net_nonblocking(FlSock s, int on) {
    u_long v = on ? 1 : 0;
    return ioctlsocket(s, FIONBIO, &v) == 0 ? 0 : net_error();
}
static FlSock net_socket(int family, int type) {
    if (!InitOnceExecuteOnce(&net_once, net_start, NULL, NULL)) { WSASetLastError(WSASYSNOTREADY); return FL_NOSOCK; }
    return WSASocketW(family, type, 0, NULL, 0, WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT);
}
#else
#include <sys/socket.h>
#include <sys/time.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <netdb.h>
#include <poll.h>
typedef int FlSock;
#define FL_NOSOCK (-1)
#ifdef MSG_NOSIGNAL
#define FL_SEND_FLAGS MSG_NOSIGNAL
#else
#define FL_SEND_FLAGS 0
#endif
#define FL_NET_INTR EINTR
#define FL_OPT(p) (p)
#define FL_OPT_OUT(p) (p)
static int net_error(void) { return errno; }
static void net_close(FlSock s) { close(s); }
static int net_nonblocking(FlSock s, int on) {
    int f = fcntl(s, F_GETFL);
    if (f < 0) return errno;
    f = on ? f | O_NONBLOCK : f & ~O_NONBLOCK;
    return fcntl(s, F_SETFL, f) == 0 ? 0 : errno;
}
/* Not given to programs this one starts; writing to a closed connection is an
   error, not a signal that ends the program. */
static FlSock net_ready(FlSock s) {
    if (s < 0) return s;
    fcntl(s, F_SETFD, FD_CLOEXEC);
#ifdef SO_NOSIGPIPE
    int one = 1;
    setsockopt(s, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof one);
#endif
    return s;
}
static FlSock net_socket(int family, int type) { return net_ready(socket(family, type, 0)); }
#endif
static int net_fail(FlSock s, int e) { net_close(s); return e; }
static uint32_t net_u32(const uint8_t *p) { return (uint32_t)p[0] << 24 | (uint32_t)p[1] << 16 | (uint32_t)p[2] << 8 | p[3]; }
static void net_put32(uint8_t *p, uint32_t v) { p[0] = (uint8_t)(v >> 24); p[1] = (uint8_t)(v >> 16); p[2] = (uint8_t)(v >> 8); p[3] = (uint8_t)v; }
static socklen_t net_to_sys(const uint8_t *a, struct sockaddr_storage *st) {
    memset(st, 0, sizeof *st);
    if (a[0] == 6) {
        struct sockaddr_in6 *s = (struct sockaddr_in6 *)st;
        s->sin6_family = AF_INET6;
        memcpy(&s->sin6_port, a + 2, 2);
        memcpy(&s->sin6_addr, a + 4, 16);
        s->sin6_flowinfo = net_u32(a + 20);
        s->sin6_scope_id = net_u32(a + 24);
        return sizeof *s;
    }
    struct sockaddr_in *s = (struct sockaddr_in *)st;
    s->sin_family = AF_INET;
    memcpy(&s->sin_port, a + 2, 2);
    memcpy(&s->sin_addr, a + 4, 4);
    return sizeof *s;
}
static void net_from_sys(const struct sockaddr_storage *st, uint8_t *a) {
    memset(a, 0, 28);
    if (st->ss_family == AF_INET6) {
        const struct sockaddr_in6 *s = (const struct sockaddr_in6 *)st;
        a[0] = 6;
        memcpy(a + 2, &s->sin6_port, 2);
        memcpy(a + 4, &s->sin6_addr, 16);
        net_put32(a + 20, s->sin6_flowinfo);
        net_put32(a + 24, s->sin6_scope_id);
        return;
    }
    const struct sockaddr_in *s = (const struct sockaddr_in *)st;
    a[0] = 4;
    memcpy(a + 2, &s->sin_port, 2);
    memcpy(a + 4, &s->sin_addr, 4);
}

/* The addresses of a name: a handle for flint_net_lookup_next, or 0 when
   flint_net_lookup_error has the reason. */
static _Thread_local char net_lookup_text[256];
#ifdef _WIN32
typedef struct { ADDRINFOW *all, *next; } FlFound;
#else
typedef struct { struct addrinfo *all, *next; } FlFound;
#endif
int64_t flint_net_lookup(const uint8_t *host, int64_t n) {
    if (memchr(host, 0, (size_t)n)) {
        strcpy(net_lookup_text, "file name contained an unexpected NUL byte");
        return 0;
    }
    FlFound *f = calloc(1, sizeof *f);
    if (!f) return -ENOMEM;
#ifdef _WIN32
    FlSock probe = net_socket(AF_INET, SOCK_DGRAM); /* starts Winsock */
    if (probe != FL_NOSOCK) net_close(probe);
    wchar_t *name = fl_wpath(host, n);
    ADDRINFOW hints;
    memset(&hints, 0, sizeof hints);
    hints.ai_socktype = SOCK_STREAM;
    int e = name ? GetAddrInfoW(name, NULL, &hints, &f->all) : WSAEINVAL;
    free(name);
    if (e != 0) { free(f); return -(int64_t)e; }
#else
    char *name = fl_cpath(host, n);
    struct addrinfo hints;
    memset(&hints, 0, sizeof hints);
    hints.ai_socktype = SOCK_STREAM;
    int e = name ? getaddrinfo(name, NULL, &hints, &f->all) : EAI_MEMORY;
    int sys = errno;
    free(name);
    if (e != 0) {
        free(f);
        if (e == EAI_SYSTEM) return -(int64_t)sys;
        snprintf(net_lookup_text, sizeof net_lookup_text, "%s", gai_strerror(e));
        return 0;
    }
#endif
    f->next = f->all;
    return (int64_t)(intptr_t)f;
}
int32_t flint_net_lookup_next(int64_t h, uint8_t *addr) {
    FlFound *f = (FlFound *)(intptr_t)h;
    while (f->next) {
        struct sockaddr *a = f->next->ai_addr;
        size_t len = (size_t)f->next->ai_addrlen;
        f->next = f->next->ai_next;
        if (a && (a->sa_family == AF_INET || a->sa_family == AF_INET6)) {
            struct sockaddr_storage st;
            memset(&st, 0, sizeof st);
            memcpy(&st, a, len < sizeof st ? len : sizeof st);
            net_from_sys(&st, addr);
            return 1;
        }
    }
    return 0;
}
void flint_net_lookup_end(int64_t h) {
    FlFound *f = (FlFound *)(intptr_t)h;
#ifdef _WIN32
    if (f->all) FreeAddrInfoW(f->all);
#else
    if (f->all) freeaddrinfo(f->all);
#endif
    free(f);
}
int64_t flint_net_lookup_error(uint8_t *buf, int64_t cap) {
    int64_t n = (int64_t)strlen(net_lookup_text);
    if (n > cap) n = cap;
    memcpy(buf, net_lookup_text, (size_t)n);
    return n;
}

/* Waits until a started connection is made: 0 or the error; us < 0 = forever. */
static int net_wait_connected(FlSock s, int64_t us) {
#ifdef _WIN32
    fd_set wr, ex;
    FD_ZERO(&wr); FD_SET(s, &wr);
    FD_ZERO(&ex); FD_SET(s, &ex);
    if (us > 2000000000000000) us = 2000000000000000;
    struct timeval tv = { (long)(us / 1000000), (long)(us % 1000000) };
    int r = select(0, NULL, &wr, &ex, us < 0 ? NULL : &tv);
    if (r < 0) return net_error();
    if (r == 0) return WSAETIMEDOUT;
#else
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    int64_t start = (int64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000, ms = us / 1000 + (us % 1000 > 0);
    for (;;) {
        int64_t left = -1;
        if (us >= 0) {
            clock_gettime(CLOCK_MONOTONIC, &now);
            left = ms - ((int64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000 - start);
            if (left <= 0) return ETIMEDOUT;
            if (left > 0x7FFFFFFF) left = 0x7FFFFFFF;
        }
        struct pollfd p = { s, POLLOUT, 0 };
        int r = poll(&p, 1, (int)left);
        if (r > 0) break;
        if (r < 0 && errno != EINTR) return errno;
    }
#endif
    int e = 0;
    socklen_t len = sizeof e;
    if (getsockopt(s, SOL_SOCKET, SO_ERROR, FL_OPT_OUT(&e), &len) != 0) return net_error();
    return e;
}
int64_t flint_net_connect(const uint8_t *addr, int64_t us) {
    struct sockaddr_storage st;
    socklen_t len = net_to_sys(addr, &st);
    FlSock s = net_socket(st.ss_family, SOCK_STREAM);
    if (s == FL_NOSOCK) return -(int64_t)net_error();
    int e = us > 0 ? net_nonblocking(s, 1) : 0;
    if (e) return -(int64_t)net_fail(s, e);
    if (connect(s, (struct sockaddr *)&st, len) != 0) {
        e = net_error();
#ifdef _WIN32
        if (e == WSAEWOULDBLOCK) e = net_wait_connected(s, us);
#else
        if (e == EINPROGRESS || e == EINTR) e = net_wait_connected(s, us > 0 ? us : -1);
#endif
        if (e) return -(int64_t)net_fail(s, e);
    }
    if (us > 0 && (e = net_nonblocking(s, 0))) return -(int64_t)net_fail(s, e);
    return (int64_t)s;
}
static int64_t net_bound(const uint8_t *addr, int type) {
    struct sockaddr_storage st;
    socklen_t len = net_to_sys(addr, &st);
    FlSock s = net_socket(st.ss_family, type);
    if (s == FL_NOSOCK) return -(int64_t)net_error();
#ifndef _WIN32
    /* A server can start again at once after it ended (on Windows this option
       would let two programs share the port). */
    int one = 1;
    if (type == SOCK_STREAM && setsockopt(s, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one) != 0) return -(int64_t)net_fail(s, errno);
#endif
    if (bind(s, (struct sockaddr *)&st, len) != 0) return -(int64_t)net_fail(s, net_error());
    if (type == SOCK_STREAM && listen(s, 128) != 0) return -(int64_t)net_fail(s, net_error());
    return (int64_t)s;
}
int64_t flint_net_listen(const uint8_t *addr) { return net_bound(addr, SOCK_STREAM); }
int64_t flint_net_udp(const uint8_t *addr) { return net_bound(addr, SOCK_DGRAM); }
int64_t flint_net_accept(int64_t h, uint8_t *addr) {
    struct sockaddr_storage st;
    FlSock s;
    do {
        socklen_t len = sizeof st;
        memset(&st, 0, sizeof st);
        s = accept((FlSock)h, (struct sockaddr *)&st, &len);
    } while (s == FL_NOSOCK && net_error() == FL_NET_INTR);
    if (s == FL_NOSOCK) return -(int64_t)net_error();
#ifndef _WIN32
    net_ready(s);
#ifdef __APPLE__
    net_nonblocking(s, 0); /* macOS copies it from the listener */
#endif
#else
    SetHandleInformation((HANDLE)s, HANDLE_FLAG_INHERIT, 0);
    /* Windows copies it from the listener too; Rust leaves that as it is. */
#endif
    net_from_sys(&st, addr);
    return (int64_t)s;
}
int32_t flint_net_udp_connect(int64_t h, const uint8_t *addr) {
    struct sockaddr_storage st;
    socklen_t len = net_to_sys(addr, &st);
    int r;
    do { r = connect((FlSock)h, (struct sockaddr *)&st, len); } while (r != 0 && net_error() == FL_NET_INTR);
    return r == 0 ? 0 : net_error();
}
/* Reading after the reading side was closed is the end (0), also on Windows. */
static int64_t net_read_error(void) {
    int e = net_error();
#ifdef _WIN32
    if (e == WSAESHUTDOWN) return 0;
#endif
    return -(int64_t)e;
}
static int net_len(int64_t n) { return (int)(n > 0x40000000 ? 0x40000000 : n); }
int64_t flint_net_recv(int64_t h, uint8_t *buf, int64_t n, int32_t peek) {
    int64_t r;
    do { r = recv((FlSock)h, (void *)buf, net_len(n), peek ? MSG_PEEK : 0); } while (r < 0 && net_error() == FL_NET_INTR);
    return r < 0 ? net_read_error() : r;
}
int64_t flint_net_send(int64_t h, const uint8_t *buf, int64_t n) {
    int64_t r;
    do { r = send((FlSock)h, (const void *)buf, net_len(n), FL_SEND_FLAGS); } while (r < 0 && net_error() == FL_NET_INTR);
    return r < 0 ? -(int64_t)net_error() : r;
}
int64_t flint_net_recv_from(int64_t h, uint8_t *buf, int64_t n, int32_t peek, uint8_t *addr) {
    struct sockaddr_storage st;
    int64_t r;
    do {
        socklen_t len = sizeof st;
        memset(&st, 0, sizeof st);
        r = recvfrom((FlSock)h, (void *)buf, net_len(n), peek ? MSG_PEEK : 0, (struct sockaddr *)&st, &len);
    } while (r < 0 && net_error() == FL_NET_INTR);
    if (r < 0) {
        r = net_read_error();
        if (r < 0) return r;
    }
    net_from_sys(&st, addr);
    return r;
}
int64_t flint_net_send_to(int64_t h, const uint8_t *buf, int64_t n, const uint8_t *addr) {
    struct sockaddr_storage st;
    socklen_t len = net_to_sys(addr, &st);
    int64_t r;
    do { r = sendto((FlSock)h, (const void *)buf, net_len(n), FL_SEND_FLAGS, (struct sockaddr *)&st, len); } while (r < 0 && net_error() == FL_NET_INTR);
    return r < 0 ? -(int64_t)net_error() : r;
}
int32_t flint_net_addr(int64_t h, int32_t peer, uint8_t *addr) {
    struct sockaddr_storage st;
    socklen_t len = sizeof st;
    memset(&st, 0, sizeof st);
    int r = peer ? getpeername((FlSock)h, (struct sockaddr *)&st, &len) : getsockname((FlSock)h, (struct sockaddr *)&st, &len);
    if (r != 0) return net_error();
    net_from_sys(&st, addr);
    return 0;
}
/* how: 0 reading, 1 writing, 2 both */
int32_t flint_net_shutdown(int64_t h, int32_t how) {
#ifdef _WIN32
    int w = how == 0 ? SD_RECEIVE : how == 1 ? SD_SEND : SD_BOTH;
#else
    int w = how == 0 ? SHUT_RD : how == 1 ? SHUT_WR : SHUT_RDWR;
#endif
    return shutdown((FlSock)h, w) == 0 ? 0 : net_error();
}
int64_t flint_net_clone(int64_t h) {
#ifdef _WIN32
    WSAPROTOCOL_INFOW info;
    if (WSADuplicateSocketW((FlSock)h, GetCurrentProcessId(), &info) != 0) return -(int64_t)net_error();
    FlSock s = WSASocketW(info.iAddressFamily, info.iSocketType, info.iProtocol, &info, 0, WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT);
    return s == FL_NOSOCK ? -(int64_t)net_error() : (int64_t)s;
#else
    int s = fcntl((int)h, F_DUPFD_CLOEXEC, 3);
    return s < 0 ? -(int64_t)errno : s;
#endif
}
int32_t flint_net_close(int64_t h) { net_close((FlSock)h); return 0; }
/* The options of std/net.fl that are plain numbers of the system. */
static int net_option(int32_t option, int *level, int *name) {
    switch (option) {
        case 2: *level = IPPROTO_TCP; *name = TCP_NODELAY; return 1;
        case 3: *level = IPPROTO_IP; *name = IP_TTL; return 1;
        case 4: *level = SOL_SOCKET; *name = SO_BROADCAST; return 1;
        case 5: *level = SOL_SOCKET; *name = SO_RCVTIMEO; return 1;
        case 6: *level = SOL_SOCKET; *name = SO_SNDTIMEO; return 1;
        case 7: *level = SOL_SOCKET; *name = SO_ERROR; return 1;
        case 8: *level = IPPROTO_IP; *name = IP_MULTICAST_LOOP; return 1;
        case 9: *level = IPPROTO_IP; *name = IP_MULTICAST_TTL; return 1;
        case 10: *level = IPPROTO_IPV6; *name = IPV6_MULTICAST_LOOP; return 1;
        default: return 0;
    }
}
#ifdef _WIN32
#define FL_BADOPT WSAENOPROTOOPT
#else
#define FL_BADOPT ENOPROTOOPT
#endif
int32_t flint_net_set(int64_t h, int32_t option, int64_t value) {
    int level, name, r;
    if (option == 1) return net_nonblocking((FlSock)h, value != 0);
    if (!net_option(option, &level, &name)) return FL_BADOPT;
    if (option == 5 || option == 6) {
#ifdef _WIN32
        int64_t ms = value / 1000 + (value % 1000 > 0);
        DWORD v = ms > 0xFFFFFFFE ? 0xFFFFFFFE : (DWORD)ms;
#else
        struct timeval v;
        v.tv_sec = (time_t)(value / 1000000);
        v.tv_usec = value % 1000000;
#endif
        r = setsockopt((FlSock)h, level, name, FL_OPT(&v), sizeof v);
    } else {
        int v = (int)value;
        r = setsockopt((FlSock)h, level, name, FL_OPT(&v), sizeof v);
    }
    return r == 0 ? 0 : net_error();
}
int32_t flint_net_get(int64_t h, int32_t option, int64_t *value) {
    int level, name;
    if (!net_option(option, &level, &name)) return FL_BADOPT;
    if (option == 5 || option == 6) {
#ifdef _WIN32
        DWORD v = 0;
#else
        struct timeval v = { 0, 0 };
#endif
        socklen_t len = sizeof v;
        if (getsockopt((FlSock)h, level, name, FL_OPT_OUT(&v), &len) != 0) return net_error();
#ifdef _WIN32
        *value = (int64_t)v * 1000;
#else
        *value = (int64_t)v.tv_sec * 1000000 + v.tv_usec;
#endif
        return 0;
    }
    int v = 0;
    socklen_t len = sizeof v;
    if (getsockopt((FlSock)h, level, name, FL_OPT_OUT(&v), &len) != 0) return net_error();
    *value = v;
    return 0;
}
int32_t flint_net_multicast(int64_t h, int32_t join, const uint8_t *group, uint32_t iface) {
    int r;
    if (group[0] == 6) {
        struct ipv6_mreq m;
        memcpy(&m.ipv6mr_multiaddr, group + 4, 16);
        m.ipv6mr_interface = iface;
        r = setsockopt((FlSock)h, IPPROTO_IPV6, join ? IPV6_JOIN_GROUP : IPV6_LEAVE_GROUP, FL_OPT(&m), sizeof m);
    } else {
        struct ip_mreq m;
        memcpy(&m.imr_multiaddr, group + 4, 4);
        m.imr_interface.s_addr = htonl(iface);
        r = setsockopt((FlSock)h, IPPROTO_IP, join ? IP_ADD_MEMBERSHIP : IP_DROP_MEMBERSHIP, FL_OPT(&m), sizeof m);
    }
    return r == 0 ? 0 : net_error();
}

/* ----- `flint test` -----
   The program with the tests gets: a mark, how many tests run at once, whether their
   output is captured, and their numbers (`0-4,7`). It runs them in its threads, like the
   test program of Rust, and tells `flint test` (src/testing.rs) on its standard output, on
   lines with the mark, which one starts and how it ended. A panic ends only its test. */
static struct {
    int32_t (*const *tests)(void);
    const char *mark;
    int32_t *list, count, next, hide;
} fl_tests;

static void fl_test(int32_t i) {
    FL_OUT_LOCK();
    printf("\x01%s S %d\n", fl_tests.mark, i);
    fflush(stdout);
    FL_OUT_UNLOCK();
    FlCapture *c = fl_tests.hide ? flint_capture_new() : NULL, *before = flint_capture_set(c);
    FlProgram run = { fl_tests.tests[i], 0 };
    FlStr msg = { NULL, 0, 0 };
    int bad = flint_catch(fl_program, &run, &msg);
    flint_capture_set(before);
    FL_OUT_LOCK();
    int64_t n = c ? c->text.len : 0;
    printf("\x01%s D %d %d %d %lld %lld\n", fl_tests.mark, i, bad, run.code, (long long)msg.len, (long long)n);
    if (msg.len) fwrite(msg.data, 1, (size_t)msg.len, stdout);
    if (n) fwrite(c->text.data, 1, (size_t)n, stdout);
    fflush(stdout);
    FL_OUT_UNLOCK();
    free(msg.data);
    flint_capture_free(c);
}
static void fl_test_worker(void *unused) {
    (void)unused;
    for (int32_t k; (k = __atomic_fetch_add(&fl_tests.next, 1, __ATOMIC_RELAXED)) < fl_tests.count;) fl_test(fl_tests.list[k]);
}
int32_t flint_test_main(int32_t argc, char **argv, int32_t (*start)(void), int32_t (*const *tests)(void), int32_t total) {
    flint_env_start(1, argv);
#ifdef _WIN32
    fl_only_name = 1;
#endif
    int32_t code = flint_main(start);
    if (code != 0 || argc < 5) return code ? code : 2;
    fl_tests.tests = tests;
    fl_tests.mark = argv[1];
    int32_t threads = atoi(argv[2]);
    fl_tests.hide = atoi(argv[3]);
    fl_tests.list = malloc(((size_t)total + 1) * sizeof(int32_t));
    if (!fl_tests.list) return 2;
    for (char *p = argv[4]; *p;) {
        long a = strtol(p, &p, 10), b = a;
        if (*p == '-') b = strtol(p + 1, &p, 10);
        for (; a <= b && a < total && fl_tests.count < total; a++) fl_tests.list[fl_tests.count++] = (int32_t)a;
        if (*p != ',') break;
        p++;
    }
    if (threads > fl_tests.count) threads = fl_tests.count;
    uint64_t *more = calloc((size_t)(threads > 1 ? threads : 1), sizeof(uint64_t));
    for (int32_t t = 1; more && t < threads; t++) more[t] = flint_thread_spawn(fl_test_worker, NULL);
    fl_test_worker(NULL);
    for (int32_t t = 1; more && t < threads; t++) if (more[t]) flint_thread_join(more[t]);
    fflush(stdout);
    return 0;
}
"#;

/// The `clang` to call: `FLINT_CLANG`, else `clang` on PATH, else (Windows)
/// the usual LLVM install folder.
pub fn find_clang() -> String {
    if let Ok(c) = std::env::var("FLINT_CLANG") {
        return c;
    }
    if cfg!(windows) && Command::new("clang").arg("--version").output().is_err() {
        for p in [r"C:\Program Files\LLVM\bin\clang.exe", r"C:\Program Files (x86)\LLVM\bin\clang.exe"] {
            if Path::new(p).is_file() {
                return p.to_string();
            }
        }
    }
    "clang".to_string()
}

/// Compiles the changed modules and links the executable.
/// The constants of types that the program uses and whose value depends on a type
/// (`T::ANGLE` with `T` = `Square`), for `interp::compute_consts`. As in Rust, only code
/// made for known types can tell; what this compiler does not support yet is left out.
pub fn const_uses(program: &Program, project: &Project, info: &Info) -> BTreeSet<ConstUse> {
    let mut uses = BTreeSet::new();
    let mods = project.reachable(0);
    let mut errs = Vec::new();
    let mut ctx = program_ctx(program, project, info, &mods, &mut errs);
    ctx.no_std = crate::modules::NO_STD.load(std::sync::atomic::Ordering::Relaxed);
    for i in (0..project.files.len()).filter(|i| mods.contains(i)) {
        let _ = emit_module(program, project, info, &ctx, i, &HashMap::default(), &mut uses);
    }
    uses
}

pub fn build(program: &Program, project: &Project, info: &Info, opts: &Options) -> Result<Report, Failure> {
    // What the main file reaches through `use` and the prelude.
    let mods = project.reachable(0);
    let mut errs = check_items(program, project, &mods);
    let mut ctx = program_ctx(program, project, info, &mods, &mut errs);
    ctx.target = opts.layout();
    ctx.unwind = opts.unwind();
    ctx.no_std = opts.no_std;
    // The vectors behind `#[align(N)]` (`Ctx::align_mark`): on 32-bit ARM LLVM
    // places those of 16 bytes only at multiples of 8.
    if opts.target.as_deref().is_some_and(|t| t.starts_with("arm") || t.starts_with("thumb")) {
        let aligns = program.structs.iter().filter_map(|s| s.align.as_ref()).chain(program.enums.iter().filter_map(|e| e.align.as_ref()));
        for (_, span) in aligns.filter(|a| a.0 == 16) {
            let mut d = Diag::new(span.clone(), "`#[align(16)]` is not supported on 32-bit ARM yet");
            d.help("use `#[align(32)]`, whose addresses are multiples of 16 too");
            errs.push(d);
        }
    }
    let n = project.files.len();
    let mut code = HashMap::default();
    let small: HashMap<String, SmallFn> = if opts.release { (0..n).filter(|i| mods.contains(i)).flat_map(|i| small_fns(program, project, i)).collect() } else { HashMap::default() };
    for i in (0..n).filter(|i| mods.contains(i)) {
        match emit_module(program, project, info, &ctx, i, &small, &mut BTreeSet::new()) {
            Ok(c) => {
                code.insert(i, c);
            }
            Err(mut e) => errs.append(&mut e),
        }
    }
    if !errs.is_empty() {
        return Err(Failure::Program(errs));
    }
    let tool = |e: std::io::Error, what: &Path| Failure::Tool(format!("cannot write `{}`: {e}", what.display()));
    std::fs::create_dir_all(&opts.build_dir).map_err(|e| tool(e, &opts.build_dir))?;
    let cache_path = opts.build_dir.join("cache.txt");
    let old = read_cache(&cache_path);
    let mut cache = String::new();
    let mut objects = Vec::new();

    let flags = opts.cflags();
    if opts.no_std {
        // The freestanding runtime (no C library) and the bridge to the panic handler.
        let c_flags: Vec<String> = flags.iter().cloned().chain(["-ffreestanding".into(), "-fno-builtin".into()]).collect();
        let bridge = nostd_bridge(program, &ctx);
        let rt_hash = hash(&format!("{NOSTD_C}{bridge}{c_flags:?}"));
        let rt_obj = opts.build_dir.join("flint_nostd.o");
        let bridge_obj = opts.build_dir.join("_panic.o");
        if !(old.get("@nostd").is_some_and(|e| e.src == rt_hash) && rt_obj.is_file() && bridge_obj.is_file()) {
            let c = opts.build_dir.join("flint_nostd.c");
            std::fs::write(&c, NOSTD_C).map_err(|e| tool(e, &c))?;
            let mut a = c_flags.clone();
            a.extend(["-c".into(), c.to_string_lossy().to_string(), "-o".into(), rt_obj.to_string_lossy().to_string()]);
            run_clang(&opts.clang, &a.iter().map(String::as_str).collect::<Vec<_>>())?;
            let ll = opts.build_dir.join("_panic.ll");
            std::fs::write(&ll, &bridge).map_err(|e| tool(e, &ll))?;
            let mut a = flags.clone();
            a.extend(["-c".into(), "-Wno-override-module".into(), ll.to_string_lossy().to_string(), "-o".into(), bridge_obj.to_string_lossy().to_string()]);
            run_clang(&opts.clang, &a.iter().map(String::as_str).collect::<Vec<_>>())?;
        }
        let _ = writeln!(cache, "@nostd {rt_hash} -");
        objects.push(rt_obj.to_string_lossy().to_string());
        objects.push(bridge_obj.to_string_lossy().to_string());
    } else {
        // The runtime.
        let rt_hash = hash(&format!("{RUNTIME_C}{flags:?}"));
        let rt_obj = opts.build_dir.join("flint_rt.o");
        if !(old.get("@runtime").is_some_and(|e| e.src == rt_hash) && rt_obj.is_file()) {
            let c = opts.build_dir.join("flint_rt.c");
            std::fs::write(&c, RUNTIME_C).map_err(|e| tool(e, &c))?;
            let mut a = flags.clone();
            if matches!(opts.unwind(), Unwind::Itanium(_)) {
                // Panics pass through functions of the runtime.
                a.push("-fexceptions".into());
            }
            a.extend(["-c".into(), c.to_string_lossy().to_string(), "-o".into(), rt_obj.to_string_lossy().to_string()]);
            run_clang(&opts.clang, &a.iter().map(String::as_str).collect::<Vec<_>>())?;
        }
        let _ = writeln!(cache, "@runtime {rt_hash} -");
        objects.push(rt_obj.to_string_lossy().to_string());

        // The start (globals' values, then `main`).
        let start = start_module(program, project, info, &ctx, opts.tests.as_deref());
        let start_hash = hash(&start);
        let start_obj = opts.build_dir.join("_start.o");
        if !(old.get("@start").is_some_and(|e| e.src == start_hash) && start_obj.is_file()) {
            let ll = opts.build_dir.join("_start.ll");
            std::fs::write(&ll, &start).map_err(|e| tool(e, &ll))?;
            let mut a = flags.clone();
            a.extend(["-c".into(), "-Wno-override-module".into(), ll.to_string_lossy().to_string(), "-o".into(), start_obj.to_string_lossy().to_string()]);
            run_clang(&opts.clang, &a.iter().map(String::as_str).collect::<Vec<_>>())?;
        }
        let _ = writeln!(cache, "@start {start_hash} -");
        objects.push(start_obj.to_string_lossy().to_string());
    }

    let stems: Vec<String> = project.files.iter().map(|f| file_stem(&f.module)).collect();
    let ifaces: Vec<String> = (0..n).map(|i| hash(&interface(program, project, i))).collect();
    let mut report = Report { compiled: Vec::new(), up_to_date: Vec::new() };
    for i in (0..n).filter(|i| mods.contains(i)) {
        let stem = &stems[i];
        // The generated code itself (it also holds the generic code of other
        // modules used here), and the clang options: other `[target] flags` give other code.
        let src = hash(&format!("{}{}{flags:?}", project.files[i].src, code[&i]));
        let mut deps = BTreeMap::new();
        for (from, _, to) in &project.links {
            if *from == i && mods.contains(to) {
                deps.insert(stems[*to].clone(), ifaces[*to].clone());
            }
        }
        let obj = opts.build_dir.join(format!("{stem}.o"));
        let fresh = match old.get(stem) {
            Some(e) => e.src == src && e.deps == deps && obj.is_file(),
            None => false,
        };
        if fresh {
            report.up_to_date.push(stem.clone());
        } else {
            let ll = opts.build_dir.join(format!("{stem}.ll"));
            std::fs::write(&ll, &code[&i]).map_err(|e| tool(e, &ll))?;
            let mut a = flags.clone();
            a.extend(["-c".into(), "-Wno-override-module".into(), ll.to_string_lossy().to_string(), "-o".into(), obj.to_string_lossy().to_string()]);
            run_clang(&opts.clang, &a.iter().map(String::as_str).collect::<Vec<_>>())?;
            report.compiled.push(stem.clone());
        }
        let deps_text: String = deps.iter().map(|(m, h)| format!(" {m}={h}")).collect();
        let _ = writeln!(cache, "{stem} {src} {}{deps_text}", ifaces[i]);
        objects.push(obj.to_string_lossy().to_string());
    }
    std::fs::write(&cache_path, cache).map_err(|e| tool(e, &cache_path))?;

    // The icon, only in a program for Windows.
    let windows = opts.target.as_deref().map_or(cfg!(windows), |t| t.contains("windows"));
    if let (Some(ico), true, false) = (&opts.icon, windows, opts.no_std) {
        let bad = |e: String| Failure::Tool(format!("cannot use the icon `{}`: {e}", ico.display()));
        let data = std::fs::read(ico).map_err(|e| bad(e.to_string()))?;
        let res = opts.build_dir.join("_icon.res");
        std::fs::write(&res, crate::win_icon::resource(&data).map_err(bad)?).map_err(|e| tool(e, &res))?;
        objects.push(res.to_string_lossy().to_string());
    }

    let mut args: Vec<&str> = objects.iter().map(String::as_str).collect();
    args.extend(opts.link.iter().map(String::as_str));
    let target_flag = opts.target.as_ref().map(|t| format!("--target={t}"));
    if let Some(t) = &target_flag {
        args.push(t);
    }
    args.extend(opts.target_flags.iter().map(String::as_str));
    let script = opts.linker_script.as_ref().map(|p| p.to_string_lossy().to_string());
    if opts.no_std {
        // No C library, no start files: the linker script says where everything goes.
        args.extend(["-nostdlib", "-ffreestanding"]);
        // lld unless `[target] flags` name another linker (e.g. `-fuse-ld=bfd`)
        if !opts.target_flags.iter().any(|f| f.starts_with("-fuse-ld=")) {
            args.push("-fuse-ld=lld");
        }
        if let Some(sc) = &script {
            args.push("-T");
            args.push(sc);
        }
    } else {
        // Threads of the runtime (`flint_thread_spawn`) use pthreads outside of Windows.
        if !windows {
            args.push("-pthread");
        } else {
            // Sockets (`flint_net_*`).
            args.push("-lws2_32");
            // Waiting on an address (`flint_thread_wait`).
            args.push("-lsynchronization");
        }
    }
    // Leave out functions and data nothing uses (each is in its own section).
    let target = opts.target.clone().unwrap_or_default();
    let msvc = if opts.target.is_some() { target.contains("windows") && !target.contains("gnu") } else { cfg!(windows) && !cfg!(target_env = "gnu") };
    let apple = if opts.target.is_some() { target.contains("apple") || target.contains("darwin") } else { cfg!(target_vendor = "apple") };
    args.push(if msvc { "-Wl,/OPT:REF" } else if apple { "-Wl,-dead_strip" } else { "-Wl,--gc-sections" });
    if opts.no_console && !opts.no_std {
        // Like Rust's `#![windows_subsystem = "windows"]`; the program still starts in `main`.
        if msvc {
            args.extend(["-Wl,/SUBSYSTEM:WINDOWS", "-Wl,/ENTRY:mainCRTStartup"]);
        } else if windows {
            args.push("-Wl,--subsystem,windows");
        }
    }
    let out = opts.output.to_string_lossy().to_string();
    args.push("-o");
    args.push(&out);
    run_clang(&opts.clang, &args)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    /// The headers of Windows define short words as macros (`#define small char` in
    /// `rpcndr.h`): a name like that in the runtime does not compile there, and only there.
    #[test]
    fn runtime_uses_no_names_of_windows_macros() {
        let taken = [
            "small", "hyper", "near", "far", "huge", "interface", "min", "max", "pascal", "cdecl", "grp1", "grp2", "grp3", "stm1", "rad1",
            "IN", "OUT", "OPTIONAL", "ERROR", "DELETE", "IGNORE", "STRICT", "CONST", "TRUE", "FALSE", "DIFFERENCE", "NO_ERROR", "NO_DATA", "DOMAIN", "OVERFLOW", "UNDERFLOW",
        ];
        // Only the code: no comments and no texts.
        let mut code = String::new();
        let mut rest = super::RUNTIME_C;
        while let Some(c) = rest.chars().next() {
            let end = match c {
                '/' if rest.starts_with("/*") => rest.find("*/").map(|i| i + 2),
                '/' if rest.starts_with("//") => rest.find('\n'),
                '"' | '\'' => {
                    let b = rest.as_bytes();
                    let mut i = 1;
                    while i < b.len() && b[i] != c as u8 {
                        i += 1 + (b[i] == b'\\') as usize;
                    }
                    Some(i + 1)
                }
                _ => None,
            };
            if end.is_none() {
                code.push(c);
            }
            rest = &rest[end.unwrap_or(c.len_utf8())..];
        }
        let words: Vec<&str> = code.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| taken.contains(w)).collect();
        assert!(words.is_empty(), "names that Windows headers define as macros: {words:?}");
        assert!(code.contains("fl_writef"));
    }
}

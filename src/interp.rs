//! Tree-walking interpreter. Runs only programs that passed the checker.

use std::cell::RefCell;
use std::cmp::Ordering;
use crate::tables::{HashMap, HashSet};
use std::fmt;
use std::rc::{Rc, Weak};

use crate::ast::*;
use crate::checker::{ConstArg, EmptyShape, ConstCall, EnumRt, Info, Kept, KeptPart};
use crate::error::Diag;
use crate::types::{parse_float_literal, parse_int_literal, size_param, Shape, Type, SIZE_MARK};

const MAX_CALL_DEPTH: usize = 10_000;

#[path = "heap.rs"]
mod heap;
#[path = "rt.rs"]
mod rt;
#[path = "fs_rt.rs"]
mod fs_rt;
pub use fs_rt::PROGRAM_ARGS;
#[path = "net_rt.rs"]
mod net_rt;
#[path = "sync_rt.rs"]
mod sync_rt;
#[path = "deref_rt.rs"]
mod deref_rt;
pub use heap::HeapOptions;

#[derive(Debug, Clone)]
pub enum Value {
    Int(i128, Type),
    UInt(u128, Type),
    Float(f64, Type),
    Bool(bool),
    Char(char),
    Str(String),
    /// A borrow points to a variable's slot, and optionally into its fields
    /// (`mut p.pos.x` = slot of `p`, path `[index of pos, index of x]`).
    /// Reading a variable that holds a borrow gives the borrowed value.
    Ref(Slot, Vec<usize>),
    /// A closure is a `Struct` too, see `closure_value`.
    Func(FnRef),
    /// Struct name and field values in declaration order.
    Struct(Rc<str>, Vec<Value>),
    Tuple(Vec<Value>),
    /// `Ok(value)` (true) or `Err(error)` (false).
    Result(bool, Box<Value>),
    /// A value of an enum: the enum, the number of the variant (its position)
    /// and the data it carries (in declaration order).
    Enum(Rc<EnumRt>, usize, Vec<Value>),
    /// A fixed-length array; its elements are stored inline like fields.
    Array(Vec<Value>),
    /// A slice: elements `start .. start + len` of the array at `path` in a slot.
    Slice(Slot, Vec<usize>, usize, usize),
    /// A raw pointer.
    Ptr(Ptr),
    Void,
}

/// A raw pointer as the interpreter sees it. There is no real memory, so a
/// pointer names a variable (weakly: the variable may end while the pointer
/// still exists) and a path inside it.
#[derive(Debug, Clone)]
pub enum Ptr {
    Var {
        slot: Weak<RefCell<Value>>,
        /// The pointed value; for an element of an array, the array.
        path: Vec<usize>,
        /// `Some(i)`: element `i` of the array at `path` (pointer arithmetic
        /// moves `i`); `None`: the value at `path`, moved by `off` elements.
        index: Option<i128>,
        off: i128,
        /// The variable, for messages.
        name: Rc<str>,
        /// After a cast to another pointer type (`(*const u8)p`): the type
        /// really stored there and the type the pointer now shows. The
        /// interpreter has no bytes to read as another type.
        view: Option<(Type, Type)>,
    },
    /// A fixed address from `(u32*)0x40021000`, and the size of the element.
    Addr(u128, u64),
}

/// Storage of one variable; shared so references can point to it.
pub type Slot = Rc<RefCell<Value>>;

fn slot(v: Value) -> Slot {
    Rc::new(RefCell::new(v))
}

/// A function value: a named function (or `Type::name`) or a lambda (identified by its position).
#[derive(Debug, Clone)]
pub enum FnRef {
    Named(String),
    Lambda(usize, usize),
}

/// The value at `path` inside `v`.
fn at<'v>(v: &'v Value, path: &[usize]) -> &'v Value {
    path.iter().fold(v, |v, &i| match v {
        Value::Struct(_, fields) | Value::Tuple(fields) | Value::Array(fields) | Value::Enum(_, _, fields) => &fields[i],
        _ => unreachable!("checker guarantees a struct"),
    })
}

/// The value itself: a borrow (returned by a function) leads to the borrowed data.
fn deref(v: Value) -> Value {
    match v {
        Value::Ref(target, path) => at(&target.borrow(), &path).clone(),
        v => v,
    }
}

/// The elements at a location: an array, or the window of a slice stored there.
fn window((s, path): (Slot, Vec<usize>)) -> Window {
    let found = match at(&s.borrow(), &path) {
        Value::Array(items) => Err(items.len()),
        Value::Slice(s2, p2, start, len) => Ok((s2.clone(), p2.clone(), *start, *len)),
        _ => unreachable!("checker guarantees an array"),
    };
    match found {
        Ok(w) => w,
        Err(len) => (s, path, 0, len),
    }
}

/// Where a variable's value really is: a borrow leads to the borrowed data.
fn follow(slot: Slot) -> (Slot, Vec<usize>) {
    let target = match &*slot.borrow() {
        Value::Ref(target, path) => Some((target.clone(), path.clone())),
        _ => None,
    };
    target.unwrap_or((slot, Vec::new()))
}

/// Whether a value is empty or has an empty part.
fn has_empty(v: &Value) -> bool {
    match v {
        Value::Void => true,
        Value::Struct(_, items) | Value::Tuple(items) | Value::Array(items) => items.iter().any(has_empty),
        _ => false,
    }
}

fn no_value(span: &Span) -> Diag {
    let mut d = runtime_error(span, "this place has no value yet");
    d.label("nothing was written here, the value was taken out, or another field of the union was written last");
    d
}

fn at_mut<'v>(v: &'v mut Value, path: &[usize]) -> &'v mut Value {
    path.iter().fold(v, |v, &i| match v {
        Value::Struct(_, fields) | Value::Tuple(fields) | Value::Array(fields) | Value::Enum(_, _, fields) => &mut fields[i],
        _ => unreachable!("checker guarantees a struct"),
    })
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Int(v, _) => write!(f, "{v}"),
            Value::UInt(v, _) => write!(f, "{v}"),
            Value::Float(v, Type::F32) => write!(f, "{}", *v as f32),
            Value::Float(v, _) => write!(f, "{v}"),
            Value::Bool(b) => write!(f, "{b}"),
            Value::Char(c) => write!(f, "{c}"),
            Value::Str(s) => f.write_str(s),
            Value::Ref(s, path) => write!(f, "{}", at(&s.borrow(), path)),
            Value::Func(_) => f.write_str("<function>"),
            Value::Struct(name, _) => write!(f, "<{name}>"),
            // `Red`, `Circle(2.5)`, `Rect { w = 2, h = 3 }`
            Value::Enum(e, i, data) => {
                let v = &e.variants[*i];
                f.write_str(&v.name)?;
                if let Some(names) = &v.fields {
                    let parts: Vec<String> = names.iter().zip(data).map(|(n, d)| format!("{n} = {d}")).collect();
                    write!(f, " {{ {} }}", parts.join(", "))
                } else if v.tuple {
                    let parts: Vec<String> = data.iter().map(|d| d.to_string()).collect();
                    write!(f, "({})", parts.join(", "))
                } else {
                    Ok(())
                }
            }
            Value::Tuple(items) => {
                let items: Vec<String> = items.iter().map(|v| v.to_string()).collect();
                write!(f, "({})", items.join(", "))
            }
            Value::Array(items) => {
                let items: Vec<String> = items.iter().map(|v| v.to_string()).collect();
                write!(f, "[{}]", items.join(", "))
            }
            Value::Slice(s, path, start, len) => {
                let data = s.borrow();
                let Value::Array(items) = at(&data, path) else {
                    unreachable!("a slice points into an array")
                };
                let items: Vec<String> = items[*start..start + len].iter().map(|v| v.to_string()).collect();
                write!(f, "[{}]", items.join(", "))
            }
            Value::Ptr(Ptr::Addr(a, _)) => write!(f, "0x{a:X}"),
            Value::Ptr(Ptr::Var { name, .. }) => write!(f, "<pointer to {name}>"),
            Value::Result(true, v) => write!(f, "Ok({v})"),
            Value::Result(false, v) => write!(f, "Err({v})"),
            Value::Void => Ok(()),
        }
    }
}

/// The variables of one block. `order` keeps every slot in the order the
/// variables were made, so that their values are cleaned up in reverse order.
#[derive(Default)]
struct Scope {
    vars: HashMap<String, Slot>,
    order: Vec<Slot>,
}

impl Scope {
    fn insert(&mut self, name: String, s: Slot) {
        self.order.push(s.clone());
        self.vars.insert(name, s);
    }

    fn get(&self, name: &str) -> Option<&Slot> {
        self.vars.get(name)
    }
}

enum Flow {
    Normal,
    Return(Value),
    Break,
    Continue,
}

type RResult<T> = Result<T, Diag>;

struct Interpreter<'a> {
    /// Functions by name; struct functions as `Type::name`.
    funcs: HashMap<String, &'a Func>,
    lambdas: HashMap<(usize, usize), &'a Func>,
    /// Field names of every struct, in declaration order.
    struct_fields: HashMap<&'a str, Vec<&'a str>>,
    copy_structs: HashSet<&'a str>,
    /// Every enum by name.
    enums: HashMap<String, Rc<EnumRt>>,
    /// For every method: does it borrow `this` (`this` / `mut this`)?
    receivers: HashMap<(String, String), bool>,
    info: &'a Info,
    scopes: Vec<Scope>,
    /// The simulated heap (`std::heap`).
    heap: heap::Heap,
    /// Temporary values lent to a call (`f(makeList())`): they live until the
    /// end of the statement, like in Rust.
    temps: Vec<Slot>,
    /// Structs with `impl Drop` (their `drop` runs when the owner ends).
    drop_types: HashSet<String>,
    /// Structs with `impl NoDrop` and unions: their fields are never cleaned up.
    no_drop: HashSet<String>,
    /// Types with `impl Clone`: `x.copy()` calls it.
    clone_types: HashSet<String>,
    /// `extern` methods (built into the interpreter), by the address of their declaration.
    /// Methods that take `own this`.
    own_receivers: HashSet<*const Func>,
    /// The type parameters of a method that the trait calls otherwise: `(here, in the trait)`.
    trait_params: HashMap<*const Func, Vec<(String, String)>>,
    depth: usize,
    /// The `Err` passed on by `try`, on its way out of the current function.
    propagating: Option<Value>,
    /// Set while an arm of a `match` inside an expression leaves by `return`, `break`
    /// or `continue`: the expression unwinds to its statement.
    jump: Option<Flow>,
    /// What the arm of a `match` with a value gave.
    arm_value: Option<Value>,
    /// A panic came while cleaning up after another one.
    ended: bool,
    /// The program cleans up after a panic.
    panicking: bool,
    /// Shows a panic that the program catches.
    report: Option<&'a dyn Fn(&Diag)>,
    /// The value of `$` for each enclosing `[ ]` (the last index), innermost last.
    dollars: Vec<i128>,
    /// Global variables (one slot each, for the whole run).
    globals: HashMap<String, Slot>,
    /// Values of the constant parameters (`N`) of each running generic function, innermost last.
    genv: Vec<HashMap<String, i128>>,
    /// What the parameters of a generic trait stand for in its default bodies, by the
    /// name of the method (`S::twice[f64]`: `T` is `f64`).
    default_env: HashMap<String, Vec<(String, String)>>,
    /// Names of types that are not in `Info::rt_enums` (seen only in values); their
    /// numbers go on after those.
    more_types: RefCell<Vec<String>>,
    /// For every running call: the name of its pack parameter (`args` of `Args... args`).
    packs: Vec<Option<String>>,
    /// And the name of its pack of types (`Args`).
    pack_type: Vec<Option<String>>,
    /// The constant parameters for the next `call_func` (taken from `this`).
    next_env: Option<HashMap<String, i128>>,
    /// What the closure called next keeps: names and values for the scope of its body.
    next_captures: Vec<(String, Value)>,
    /// Globals whose value cannot be computed, and why.
    failed: HashMap<String, Diag>,
    /// What `Info::generic_args` says in the value of the global that is computed now.
    global_args: Option<&'a HashMap<(usize, usize), Vec<(String, ConstArg)>>>,
    program: &'a Program,
    /// The sizes of types (`mem::sizeOf<T>()`), when the program asks for one.
    /// Answers of `if const (T : Trait)`: the type's name and where the question is.
    has_traits: RefCell<HashMap<(String, usize), bool>>,
    /// The type parameter of a pack and the value `foreach` is at.
    pack_item: Option<(String, Value)>,
    /// While `const { }` blocks run: the types of the type parameters.
    known: Vec<Known>,
    /// The last question of a `const { }` block, when the answer was no.
    lacks: Option<(KnownHere, String)>,
    sizes: std::cell::OnceCell<crate::native::TypeSizes>,
}

/// Elements `start .. start + len` of the array at `path` in a slot.
type Window = (Slot, Vec<usize>, usize, usize);

/// Runs `main` (or `entry`) and returns the process exit code (`void fn main()` gives 0).
pub fn run(program: &Program, info: &Info, options: HeapOptions, report: &dyn Fn(&Diag)) -> Result<i32, Diag> {
    let mut it = interpreter(program, info, options, false)?;
    it.report = Some(report);
    let main = it.funcs.get(crate::checker::MAIN_EXIT).or(it.funcs.get("main"));
    let main = *main.expect("checker guarantees `main`");
    let result = it.call_func(main, None, Vec::new(), &main.name.1);
    rt::stop_terminal();
    let code = match result? {
        Value::Int(code, _) => code as i32,
        _ => 0,
    };
    let mut kept = HashSet::default();
    for g in it.globals.values() {
        it.owned_blocks(&g.borrow(), &mut kept);
    }
    it.heap.report(&kept);
    Ok(code)
}

/// What `print` and `eprint` write while a test runs (`None`: the ordinary output).
pub static CAPTURE: std::sync::Mutex<Option<Vec<u8>>> = std::sync::Mutex::new(None);

/// Writes a text of the program to the standard output or error, or into the capture.
fn write_out(text: &str, to_err: bool) {
    if let Ok(mut c) = CAPTURE.lock() {
        if let Some(c) = c.as_mut() {
            c.extend_from_slice(text.as_bytes());
            return;
        }
    }
    if to_err { eprint!("{text}") } else { print!("{text}") }
}

/// `flint test --interp`: runs the functions one after another in one program, so they
/// share its `static`s (as in the native program). `done` gets the exit code or the panic.
/// An error is one that ends the program.
pub fn run_tests(program: &Program, info: &Info, options: HeapOptions, tests: &[String], report: &dyn Fn(&Diag), start: &mut dyn FnMut(usize), done: &mut dyn FnMut(usize, Result<i32, Diag>)) -> Result<(), Diag> {
    let mut it = interpreter(program, info, options, false)?;
    it.report = Some(report);
    for (k, name) in tests.iter().enumerate() {
        let f = it.funcs[name.as_str()];
        start(k);
        let state = it.state();
        let result = it.call_func(f, None, Vec::new(), &f.name.1);
        rt::stop_terminal();
        done(k, match result {
            Ok(Value::Int(code, _)) => Ok(code as i32),
            Ok(_) => Ok(0),
            Err(e) if it.ended => return Err(e),
            Err(e) => {
                it.go_on(state);
                report(&e);
                Err(e)
            }
        });
    }
    Ok(())
}

/// Generators of `#[derive(...)]` are running: what they print goes to the standard
/// error, so that it does not mix with what the compiler prints (`check --json`).
static GENERATING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Runs functions `own Writer fn name()` and gives the texts they made, or the number
/// of the one that failed.
pub fn run_generators(program: &Program, info: &Info, names: &[String]) -> Result<Vec<String>, (usize, Diag)> {
    let mut it = interpreter(program, info, HeapOptions::default(), false).map_err(|d| (0, d))?;
    let before = GENERATING.swap(true, std::sync::atomic::Ordering::Relaxed);
    let mut run = || {
        let mut out = Vec::new();
        for (k, name) in names.iter().enumerate() {
            let f = it.funcs[name.as_str()];
            match it.call_func(f, None, Vec::new(), &f.name.1).map(deref) {
                Ok(Value::Str(s)) => out.push(s),
                Ok(_) => out.push(String::new()),
                Err(d) => return Err((k, d)),
            }
        }
        Ok(out)
    };
    let result = run();
    GENERATING.store(before, std::sync::atomic::Ordering::Relaxed);
    result
}

/// An interpreter for the program, with its globals set. A value that cannot be computed
/// is an error, or goes to `failed` with `keep_failed`.
fn interpreter<'a>(program: &'a Program, info: &'a Info, options: HeapOptions, keep_failed: bool) -> Result<Interpreter<'a>, Diag> {
    let mut funcs: HashMap<String, &Func> = program
        .funcs
        .iter()
        .map(|f| (f.name.0.clone(), f))
        .collect();
    let mut receivers = HashMap::default();
    let mut drop_types = HashSet::default();
    let mut no_drop: HashSet<String> = program.structs.iter().filter(|s| s.union).map(|s| s.name.0.clone()).collect();
    let mut clone_types = HashSet::default();
    let mut own_receivers = HashSet::default();
    let mut trait_params = HashMap::default();
    for imp in &program.impls {
        let Some(t) = imp.trait_name.as_ref().and_then(|t| program.traits.iter().find(|x| x.name.0 == t.0)) else { continue };
        for m in imp.methods.iter().filter(|m| !m.func.generics.is_empty()) {
            let Some(of) = t.methods.iter().find(|x| x.func.name.0 == crate::ast::base_method_name(&m.func.name.0)) else { continue };
            let names: Vec<(String, String)> = m.func.generics.iter().zip(&of.func.generics).map(|(a, b)| (a.name.0.clone(), b.name.0.clone())).collect();
            if names.iter().any(|(a, b)| a != b) {
                trait_params.insert(&m.func as *const Func, names);
            }
        }
    }
    for imp in &program.impls {
        if imp.trait_name.as_ref().is_some_and(|t| t.0 == "std::core::NoDrop") {
            no_drop.insert(imp.target.0.clone());
        }
        if imp.trait_name.as_ref().is_some_and(|t| t.0 == "std::core::Drop") {
            drop_types.insert(imp.target.0.clone());
        }
        if imp.trait_name.as_ref().is_some_and(|t| t.0 == "std::core::Clone") {
            clone_types.insert(imp.target.0.clone());
        }
        for m in &imp.methods {
            if matches!(m.receiver, Some((Mode::Own, _))) {
                own_receivers.insert(&m.func as *const Func);
            }
            funcs.insert(format!("{}::{}", imp.target.0, m.func.name.0), &m.func);
            let by_ref = matches!(&m.receiver, Some((Mode::Read | Mode::Mut, _)));
            receivers.insert((imp.target.0.clone(), m.func.name.0.clone()), by_ref);
        }
    }
    // Default bodies of trait methods, used by the types whose `impl` leaves them out.
    let mut trait_receivers = HashMap::default();
    for t in &program.traits {
        for m in t.methods.iter().filter(|m| m.has_body) {
            if matches!(m.receiver, Some((Mode::Own, _))) {
                own_receivers.insert(&m.func as *const Func);
            }
            funcs.insert(format!("{}::{}", t.name.0, m.func.name.0), &m.func);
            let by_ref = matches!(&m.receiver, Some((Mode::Read | Mode::Mut, _)));
            trait_receivers.insert(format!("{}::{}", t.name.0, m.func.name.0), by_ref);
        }
    }
    for (method, default) in &info.default_methods {
        if let Some(&f) = funcs.get(default.as_str()) {
            funcs.insert(method.clone(), f);
            let (ty, name) = crate::ast::split_method(method).expect("`Type::method`");
            receivers.insert((ty.to_string(), name.to_string()), trait_receivers[default]);
        }
    }
    let struct_fields = program
        .structs
        .iter()
        .map(|s| {
            (
                s.name.0.as_str(),
                s.fields.iter().map(|f| f.name.0.as_str()).collect(),
            )
        })
        .collect();

    let mut lambdas = HashMap::default();
    for f in funcs.values() {
        collect_lambdas_block(&f.checks, &mut lambdas);
        collect_lambdas_block(&f.body, &mut lambdas);
    }
    let mut it = Interpreter {
        funcs,
        lambdas,
        struct_fields,
        copy_structs: program.structs.iter().filter(|s| s.copy).map(|s| s.name.0.as_str()).collect(),
        enums: info.enums.iter().map(|(n, e)| (n.clone(), Rc::new(e.clone()))).collect(),
        receivers,
        info,
        scopes: Vec::new(),
        heap: heap::Heap::new(options),
        temps: Vec::new(),
        drop_types,
        no_drop,
        clone_types,
        own_receivers,
        trait_params,
        depth: 0,
        propagating: None,
        jump: None,
        arm_value: None,
        ended: false,
        panicking: false,
        report: None,
        dollars: Vec::new(),
        globals: HashMap::default(),
        genv: vec![HashMap::default()],
        default_env: info
            .default_methods
            .iter()
            .map(|(m, d)| {
                let args = crate::trait_defaults::default_body_args(program, m, d);
                // `Self::make()` in a default body.
                let of = crate::ast::split_method(m).map(|p| p.0).filter(|t| !info.type_params.contains_key(*t)).map(str::to_string);
                let this = args.first().map(|(_, imp, _)| crate::ast::type_expr_text(&imp.target_type())).or(of).map(|t| ("Self".to_string(), t));
                let args = args.into_iter().map(|(n, _, t)| (n, crate::ast::type_expr_text(&t)));
                (m.clone(), this.into_iter().chain(args).collect::<Vec<_>>())
            })
            .filter(|(_, e)| !e.is_empty())
            .collect(),
        more_types: RefCell::new(Vec::new()),
        packs: vec![None],
        pack_type: vec![None],
        next_env: None,
        next_captures: Vec::new(),
        failed: info.no_values.clone(),
        global_args: None,
        program,
        has_traits: RefCell::default(),
        pack_item: None,
        known: Vec::new(),
        lacks: None,
        sizes: std::cell::OnceCell::new(),
    };
    // The globals get their values (known when compiling) before `main`, each
    // after the ones it uses.
    for &i in &info.global_order {
        let g = &program.globals[i];
        let value = g.value.as_ref().expect("checker orders only globals with a value");
        it.scopes = vec![Scope::default()];
        it.global_args = info.global_args.get(&g.name.0);
        let v = it.eval(value);
        it.global_args = None;
        let v = match v {
            Ok(v) => v,
            Err(d) if keep_failed => {
                it.failed.insert(g.name.0.clone(), d);
                continue;
            }
            Err(d) => return Err(d),
        };
        // (a slice of an array that is a global itself)
        let v = match (&g.ty, v) {
            (Some((TypeExpr::Array { len: None, .. }, _)), Value::Ref(s, path)) => {
                let (s, path, start, len) = window((s, path));
                Value::Slice(s, path, start, len)
            }
            (_, v) => deref(v),
        };
        it.scopes.clear();
        it.globals.insert(g.name.0.clone(), slot(v));
    }
    Ok(it)
}

/// The name of a pack of types (`Args` of `Args... args`).
fn pack_type_name(t: &TypeExpr) -> String {
    match t {
        TypeExpr::Named { name, .. } => name.clone(),
        _ => String::new(),
    }
}

/// How the message of a question `if const (T : Trait)` that has no answer begins.
const NO_TYPE: &str = "the interpreter does not know the type";

/// The types of a function's type parameters while its `const { }` blocks run.
type Known = HashMap<String, KnownHere>;

#[derive(Debug, Clone)]
struct KnownHere {
    name: String,
    /// A type parameter of the function around, not a type.
    param: bool,
    /// Those that some `if const` asks for.
    traits: Vec<String>,
    /// The value in the program it is the type of.
    at: Option<Span>,
}

impl KnownHere {
    fn has(&self, w: &WhereClause) -> bool {
        self.lacks(w).is_none()
    }

    fn lacks(&self, w: &WhereClause) -> Option<String> {
        w.traits.iter().find(|t| !self.traits.contains(&t.0)).map(|t| t.0.clone())
    }
}

/// Whether the block has a `const { }` block (also inside other statements).
fn has_const_block(block: &Block) -> bool {
    let in_arms = |s| {
        let mut found = false;
        crate::prove::arm_bodies(s, &mut |b| found |= has_const_block(b));
        found
    };
    block.iter().any(|(s, _)| in_arms(s) || match s {
        Stmt::ConstBlock(_) => true,
        Stmt::If { then_block, else_block, .. } => has_const_block(then_block) || else_block.as_ref().is_some_and(has_const_block),
        Stmt::While { body, .. } | Stmt::DoWhile { body, .. } | Stmt::Foreach { body, .. } | Stmt::Unsafe(body) | Stmt::Block(body) => has_const_block(body),
        Stmt::For { init, step, body, .. } => has_const_block(init) || has_const_block(step) || has_const_block(body),
        Stmt::Match { arms, .. } => arms.iter().any(|a| has_const_block(&a.body)),
        _ => false,
    })
}

/// The `const { }` blocks of a block, in order. `asks` answers `if const (T : Trait)`: the
/// blocks of the other branch do not run (none do when there is no answer).
fn const_blocks<'b>(block: &'b Block, asks: &dyn Fn(&WhereClause) -> Option<bool>, out: &mut Vec<&'b Block>) {
    for (s, _) in block {
        crate::prove::arm_bodies(s, &mut |b| const_blocks(b, asks, out));
        match s {
            Stmt::ConstBlock(b) => out.push(b),
            Stmt::If { cond: (Expr::HasTrait(w), _), then_block, else_block } => match (asks(w), else_block) {
                (Some(true), _) => const_blocks(then_block, asks, out),
                (Some(false), Some(b)) => const_blocks(b, asks, out),
                _ => {}
            },
            Stmt::If { then_block, else_block, .. } => {
                const_blocks(then_block, asks, out);
                if let Some(b) = else_block {
                    const_blocks(b, asks, out);
                }
            }
            Stmt::While { body, .. } | Stmt::DoWhile { body, .. } | Stmt::Foreach { body, .. } | Stmt::Unsafe(body) | Stmt::Block(body) => const_blocks(body, asks, out),
            Stmt::For { init, step, body, .. } => {
                const_blocks(init, asks, out);
                const_blocks(step, asks, out);
                const_blocks(body, asks, out);
            }
            Stmt::Match { arms, .. } => arms.iter().for_each(|a| const_blocks(&a.body, asks, out)),
            _ => {}
        }
    }
}

/// The `const` declarations of a function body (`const string F = "{0}";`), in order.
fn local_consts<'b>(block: &'b Block, out: &mut Vec<(&'b str, &'b Spanned<Expr>)>) {
    for (s, _) in block {
        crate::prove::arm_bodies(s, &mut |b| local_consts(b, out));
        match s {
            Stmt::Const { name, value, .. } => out.push((&name.0, value)),
            Stmt::If { then_block, else_block, .. } => {
                local_consts(then_block, out);
                if let Some(b) = else_block {
                    local_consts(b, out);
                }
            }
            Stmt::While { body, .. } | Stmt::DoWhile { body, .. } | Stmt::Foreach { body, .. } | Stmt::Unsafe(body) | Stmt::Block(body) | Stmt::ConstBlock(body) => local_consts(body, out),
            Stmt::For { init, step, body, .. } => {
                local_consts(init, out);
                local_consts(step, out);
                local_consts(body, out);
            }
            Stmt::Match { arms, .. } => arms.iter().for_each(|a| local_consts(&a.body, out)),
            _ => {}
        }
    }
}

/// The value of the last `const` of `LENGTH_FN` (see const_lens.rs), or what went wrong
/// and where that `const` is written.
pub fn length_value(program: &Program, info: &Info) -> Result<Option<i128>, (Diag, Span)> {
    let f = program.funcs.iter().find(|f| f.name.0 == crate::checker::const_lens::LENGTH_FN).expect("the function of the length");
    let at = f.name.1.clone();
    let mut it = interpreter(program, info, HeapOptions::default(), true).map_err(|d| (d, at.clone()))?;
    let mut consts = Vec::new();
    local_consts(&f.body, &mut consts);
    let mut frame: Vec<(&str, Slot)> = Vec::new();
    let mut last = None;
    for (name, value) in consts {
        let mut scope = Scope::default();
        frame.iter().for_each(|(n, s)| scope.insert(n.to_string(), s.clone()));
        it.scopes = vec![scope];
        let v = deref(it.eval(value).map_err(|d| (d, at.clone()))?);
        last = match &v {
            Value::Int(v, _) => i128::try_from(*v).ok(),
            Value::UInt(v, _) => i128::try_from(*v).ok(),
            _ => None,
        };
        frame.push((name, slot(v)));
    }
    Ok(last)
}

/// Runs the `const { }` blocks when compiling (like Rust's inline `const`):
/// for every call with the values of its `const` parameters and the number
/// of values of its pack, also through calls that pass them on. A `panic`
/// (or another runtime error) in one is a compile error at the call.
pub fn const_checks(program: &Program, info: &Info) -> Vec<Diag> {
    let mut errs = Vec::new();
    let mut it = match interpreter(program, info, HeapOptions::default(), true) {
        Ok(it) => it,
        Err(_) => return errs,
    };
    // Which functions have `const { }` blocks, or call (with a const call) one that has.
    let mut needs: HashSet<String> = it.funcs.iter().filter(|(_, f)| has_const_block(&f.body)).map(|(k, _)| k.clone()).collect();
    loop {
        let more: Vec<String> = info.const_calls.iter().filter(|c| needs.contains(&c.callee) && !needs.contains(&c.caller)).map(|c| c.caller.clone()).collect();
        if more.is_empty() {
            break;
        }
        needs.extend(more);
    }
    let mut seen = HashSet::default();
    // First those with `const` parameters and packs, for their calls that do not depend on
    // them (a mistake there is one of the function, not of who calls it).
    let mut keys: Vec<String> = needs.iter().cloned().collect();
    keys.sort_by_key(|k| (!takes_consts(it.funcs[k.as_str()]), k.clone()));
    for k in &keys {
        it.visit_consts(k, Vec::new(), HashMap::default(), 0, None, &mut seen, &mut errs, 0);
    }
    errs
}

/// Whether the function has `const` parameters or a pack.
fn takes_consts(f: &Func) -> bool {
    f.params.iter().any(|p| p.const_span.is_some() || p.pack)
}

/// A value of a global that native code can keep as data.
#[derive(Debug, Clone, Copy)]
pub enum Scalar {
    /// A whole number (its bits), a `bool` or a `char`.
    Bits(u128),
    Float(f64),
}

/// A use of a constant whose value depends on a type (`T::ANGLE`), with the types it has there.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ConstUse {
    /// The function that gives the value (see assoc_consts.rs).
    pub func: String,
    /// The type parameters and the names of their types.
    pub env: Vec<(String, String)>,
    pub at: (usize, usize),
}

/// Computes the values of all constants when compiling, like Rust: a value that cannot
/// be computed (a division by zero, a `panic`...) is a compile error. A constant of a
/// type (`Square::ANGLE`) counts only when the program uses it, also as in Rust; `uses`
/// are those that depend on a type. The ones that have no value and are not used go to
/// `Info::no_values`.
pub fn compute_consts(program: &Program, info: &mut Info, uses: &[ConstUse]) -> Vec<Diag> {
    // What only this interpreter cannot do is not an error of the program.
    let real = |d: &Diag| !["interpreter", "fixed address", "passed on by"].iter().any(|t| d.msg.contains(t));
    let mut errs: Vec<Diag> = Vec::new();
    let mut add = |name: &str, d: &Diag, used: Option<(&Span, String)>| {
        if !real(d) || errs.iter().any(|e| e.span == d.span) {
            return;
        }
        let mut e = d.clone();
        e.msg = format!("the value of `{name}` cannot be computed: {}", d.msg.trim_start_matches("panic: "));
        if let Some((at, text)) = used.filter(|u| *u.0 != d.span) {
            e.note(at.clone(), text);
        }
        errs.push(e);
    };
    let mut none = HashMap::default();
    let mut values = HashMap::default();
    {
        let Ok(mut it) = interpreter(program, info, HeapOptions::default(), true) else { return errs };
        for &i in &info.global_order {
            let g = &program.globals[i];
            let v = it.globals.get(&g.name.0).and_then(|s| match &*s.borrow() {
                Value::Int(v, _) => Some(Scalar::Bits(*v as u128)),
                Value::UInt(v, _) => Some(Scalar::Bits(*v)),
                Value::Bool(v) => Some(Scalar::Bits(*v as u128)),
                Value::Char(v) => Some(Scalar::Bits(*v as u128)),
                Value::Float(v, _) => Some(Scalar::Float(*v)),
                _ => None,
            });
            values.extend(v.map(|v| (g.name.0.clone(), v)));
            let Some(d) = it.failed.get(&g.name.0) else { continue };
            if program.consts.made.contains(&g.name.0) {
                match program.consts.used.get(&g.name.0) {
                    Some(at) => add(&g.name.0, d, Some((at, "it is used here".to_string()))),
                    None if real(d) => {
                        none.insert(g.name.0.clone(), d.clone());
                    }
                    None => {}
                }
            } else {
                // (an error inside a function that the value calls)
                let far = g.value.as_ref().is_some_and(|v| d.span.start < v.1.start || d.span.end > v.1.end);
                add(&g.name.0, d, far.then(|| (&g.name.1, "in the value of this global".to_string())));
            }
        }
        // `const`s inside functions. (Generic code can use its parameters in them.)
        let methods = program.impls.iter().filter(|i| i.generics.is_empty()).flat_map(|i| i.methods.iter().map(|m| &m.func));
        for f in program.funcs.iter().chain(methods).filter(|f| f.generics.is_empty() && !f.params.iter().any(|p| p.pack || p.const_span.is_some())) {
            let mut consts = Vec::new();
            local_consts(&f.body, &mut consts);
            let mut known: Vec<(String, Slot)> = Vec::new();
            for (name, value) in consts {
                if known.iter().any(|k| k.0 == name) {
                    break; // two blocks with a `const` of one name
                }
                let mut frame = Scope::default();
                known.iter().for_each(|(n, s)| frame.insert(n.clone(), s.clone()));
                it.scopes = vec![frame];
                let v = it.eval(value);
                it.scopes.clear();
                match v {
                    Ok(v) => {
                        known.push((name.to_string(), slot(deref(v))));
                    }
                    Err(d) => {
                        let far = d.span.start < value.1.start || d.span.end > value.1.end;
                        add(name, &d, far.then(|| (&value.1, "in this value".to_string())));
                        break;
                    }
                }
            }
        }
        for u in uses {
            let env: HashMap<String, i128> = u.env.iter().map(|(n, t)| (n.clone(), t.parse().unwrap_or_else(|_| it.rt_number(t)))).collect();
            let at = u.at.0..u.at.1;
            it.next_env = Some(env);
            it.scopes = vec![Scope::default()];
            let r = it.call_value(Value::Func(FnRef::Named(u.func.clone())), None, &[], &at);
            it.scopes.clear();
            if let Err(d) = r {
                let (owner, name) = u.func.rsplit_once("::").unwrap_or(("", &u.func));
                let this = u.env.iter().find(|(n, _)| n.starts_with("Self") || n == owner).map(|(_, t)| t.clone());
                let args: Vec<&str> = u.env.iter().filter(|(n, _)| n != "Self").map(|(_, t)| t.as_str()).collect();
                let owner = this.unwrap_or_else(|| if args.is_empty() { owner.to_string() } else { format!("{owner}<{}>", args.join(", ")) });
                add(&format!("{owner}::{name}"), &d, Some((&at, "it is used here".to_string())));
            }
        }
    }
    info.global_order.retain(|&i| !none.contains_key(&program.globals[i].name.0));
    info.no_values = none;
    info.values = values;
    errs
}

impl Interpreter<'_> {
    /// Runs the `const { }` blocks of `key` with the values of its `const`
    /// parameters (`bindings`) and `n` values in its pack, then those of the
    /// functions it calls with them. Errors are reported at `top` (the call
    /// in the program) when there is one.
    #[allow(clippy::too_many_arguments)]
    fn visit_consts(&mut self, key: &str, bindings: Vec<(String, Value)>, types: Known, n: usize, top: Option<(&Span, &str)>, seen: &mut HashSet<String>, errs: &mut Vec<Diag>, depth: usize) {
        if depth > 64 || !seen.insert(format!("{key}|{n}|{bindings:?}|{:?}", types.iter().collect::<std::collections::BTreeMap<_, _>>())) {
            return;
        }
        let Some(&f) = self.funcs.get(key) else { return };
        // Not from a call: the values of its `const` parameters and pack are not known.
        let open = top.is_none() && takes_consts(f);
        let pack = f.params.last().filter(|p| p.pack && !open).map(|p| p.name.0.clone());
        // The function's own `const` declarations can be used in its calls and blocks.
        let mut bindings = bindings;
        let mut consts = Vec::new();
        local_consts(&f.body, &mut consts);
        for (name, value) in consts.into_iter().filter(|_| !open) {
            let mut frame = Scope::default();
            for (n, v) in &bindings {
                frame.insert(n.clone(), slot(v.clone()));
            }
            self.scopes = vec![frame];
            let v = self.eval(value);
            self.scopes.clear();
            match v {
                Ok(v) => bindings.push((name.to_string(), deref(v))),
                Err(_) => {}
            }
        }
        let frame = || {
            let mut frame = Scope::default();
            for (name, v) in &bindings {
                frame.insert(name.clone(), slot(v.clone()));
            }
            if let Some(p) = &pack {
                frame.insert(p.clone(), slot(Value::Tuple(vec![Value::Void; n])));
            }
            frame
        };
        let mut blocks = Vec::new();
        if !open {
            const_blocks(&f.body, &|w| types.get(&w.param.0).map(|t| t.has(w)), &mut blocks);
        }
        let pack_type = f.params.last().filter(|p| p.pack).map(|p| pack_type_name(&p.ty.0));
        for b in blocks {
            self.scopes = vec![frame()];
            self.packs.push(pack.clone());
            self.pack_type.push(pack_type.clone());
            self.genv.push(HashMap::default());
            self.known.push(types.clone());
            self.lacks = None;
            let r = self.exec_block(b);
            self.known.pop();
            self.genv.pop();
            self.pack_type.pop();
            self.packs.pop();
            self.scopes.clear();
            if let Err(d) = r {
                // (which types there are is known only through the calls of `key`)
                if top.is_none() && d.msg.starts_with(NO_TYPE) {
                    continue;
                }
                let name = top.map_or(key, |t| t.1);
                let short = if name.starts_with("std::") { name.rsplit("::").next().unwrap_or(name) } else { name };
                let mut e = Diag::new(top.map_or(d.span.clone(), |t| t.0.clone()), format!("a check of `{short}` that runs when compiling fails: {}", d.msg.trim_start_matches("panic: ")));
                if top.is_some() {
                    e.label("in this call");
                    e.note(d.span.clone(), "the check fails here");
                }
                if let Some((t, tr)) = self.lacks.take() {
                    // The last question before the panic was answered with no.
                    if let Some(at) = &t.at {
                        e.span = at.clone();
                        e.label("this value");
                    }
                    let short = tr.strip_prefix("std::core::").unwrap_or(&tr);
                    // (`impl` is for the type itself: a borrow of it is written the same, but has no `Debug`)
                    let last = short.rsplit("::").next().unwrap_or(short);
                    let own = t.name.trim_start_matches("&mut ").trim_start_matches('&');
                    let add = if t.param {
                        format!("add `where {} : {last}`", t.name)
                    } else if own == t.name || last == "Printable" {
                        format!("add `impl {last} for {own} {{ ... }}`")
                    } else {
                        "give the value behind the borrow (`*r`)".to_string()
                    };
                    e.help(format!("`{}` does not have the trait `{short}`: {add}", t.name));
                }
                errs.push(e);
                return;
            }
        }
        // The calls in `key` that get its values known when compiling.
        let calls: Vec<ConstCall> = self.info.const_calls.iter().filter(|c| c.caller == key).cloned().collect();
        for c in calls {
            let Some(&g) = self.funcs.get(c.callee.as_str()) else { continue };
            if !has_const_block(&g.body) && !self.info.const_calls.iter().any(|x| x.caller == c.callee) {
                continue;
            }
            self.scopes = vec![frame()];
            self.packs.push(pack.clone());
            let mut vals = Vec::new();
            let mut ok = true;
            for (i, p) in g.params.iter().enumerate() {
                if p.const_span.is_none() {
                    continue;
                }
                let Some(a) = c.args.get(i) else { ok = false; break };
                // A `const` parameter of a function the values are not known for (yet): later, through its calls.
                if let Expr::Var(v) = &a.0 {
                    if f.params.iter().any(|q| q.name.0 == *v && q.const_span.is_some()) && !bindings.iter().any(|(b, _)| b == v) {
                        ok = false;
                        break;
                    }
                }
                match self.eval(a) {
                    Ok(v) => vals.push((p.name.0.clone(), deref(v))),
                    Err(_) => {
                        ok = false;
                        break;
                    }
                }
            }
            self.packs.pop();
            self.scopes.clear();
            if !ok {
                continue;
            }
            let fixed = g.params.iter().filter(|p| !p.pack).count();
            let spread = c.args.iter().any(|a| matches!(&a.0, Expr::Spread(_)) || matches!(&a.0, Expr::MutOf(i) if matches!(i.0, Expr::Spread(_))));
            if spread && pack.is_none() {
                continue;
            }
            // A pack given on (`inner(args...)`) is known only through the calls of `key`.
            if spread && top.is_none() && f.params.iter().any(|p| p.pack) {
                continue;
            }
            let m = if spread { n } else { c.args.len().saturating_sub(fixed) };
            let (at, name) = top.map_or((c.span.clone(), c.callee.clone()), |t| {
                // (of the library the function that the program calls, not a helper inside it)
                let lib = self.program.vis.module_at(f.name.1.start).is_some_and(|(m, _)| m.starts_with("std::"));
                (t.0.clone(), if lib { t.1.to_string() } else { c.callee.clone() })
            });
            // The types: of the pack's values, and of the other type parameters.
            let here = |k: &crate::checker::KnownType, at: Option<&Span>| match types.get(&k.name) {
                Some(t) => {
                    // (also those from an `if const` around the call: when this type has not
                    // got them, the call is never made)
                    let mut t = t.clone();
                    t.traits.extend(k.traits.iter().filter(|x| !t.traits.contains(x)).cloned().collect::<Vec<_>>());
                    t
                }
                None => KnownHere { name: k.name.clone(), traits: k.traits.clone(), param: k.param, at: at.cloned() },
            };
            let mut given: Known = HashMap::default();
            for (name, k) in self.info.call_traits.get(&(c.span.start, c.span.end)).into_iter().flatten() {
                given.insert(name.clone(), here(k, None));
            }
            if let Some(inner) = g.params.last().filter(|p| p.pack).map(|p| pack_type_name(&p.ty.0)) {
                for k in 0..m {
                    let t = if spread {
                        pack_type.as_ref().and_then(|o| types.get(&format!("{o}#{k}")).cloned())
                    } else {
                        let a = &c.args[fixed + k].1;
                        self.info.arg_traits.get(&(a.start, a.end)).map(|t| here(t, Some(a)))
                    };
                    given.extend(t.map(|t| (format!("{inner}#{k}"), t)));
                }
            }
            self.visit_consts(&c.callee, vals, given, m, Some((&at, &name)), seen, errs, depth + 1);
        }
    }
}

fn collect_lambdas_block<'a>(block: &'a Block, out: &mut HashMap<(usize, usize), &'a Func>) {
    for (stmt, _) in block {
        match stmt {
            Stmt::Let { value, .. }
            | Stmt::Const { value, .. }
            | Stmt::LetTuple { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::Value(value)
            | Stmt::Expr(value) => collect_lambdas_expr(value, out),
            Stmt::Match { value, arms } => {
                collect_lambdas_expr(value, out);
                for arm in arms {
                    collect_lambdas_block(&arm.body, out);
                }
            }
            Stmt::Return(value) => {
                if let Some(v) = value {
                    collect_lambdas_expr(v, out);
                }
            }
            Stmt::Asm { .. } => {}
            Stmt::If {
                cond,
                then_block,
                else_block,
            } => {
                collect_lambdas_expr(cond, out);
                collect_lambdas_block(then_block, out);
                if let Some(b) = else_block {
                    collect_lambdas_block(b, out);
                }
            }
            Stmt::While { cond, body } | Stmt::DoWhile { body, cond } => {
                collect_lambdas_expr(cond, out);
                collect_lambdas_block(body, out);
            }
            Stmt::For {
                init,
                cond,
                step,
                body,
            } => {
                collect_lambdas_block(init, out);
                if let Some(c) = cond {
                    collect_lambdas_expr(c, out);
                }
                collect_lambdas_block(step, out);
                collect_lambdas_block(body, out);
            }
            Stmt::Foreach { iter, body, .. } => {
                match iter {
                    ForeachIter::Items(e) => collect_lambdas_expr(e, out),
                    ForeachIter::Range { lo, hi, .. } => {
                        collect_lambdas_expr(lo, out);
                        collect_lambdas_expr(hi, out);
                    }
                }
                collect_lambdas_block(body, out);
            }
            Stmt::DerefAssign { target, value } => {
                collect_lambdas_expr(target, out);
                collect_lambdas_expr(value, out);
            }
            Stmt::Unsafe(body) | Stmt::Block(body) | Stmt::ConstBlock(body) => collect_lambdas_block(body, out),
            Stmt::Func(_) | Stmt::Break | Stmt::Continue | Stmt::Uninit { .. } => {}
        }
    }
}

fn collect_lambdas_expr<'a>(e: &'a Spanned<Expr>, out: &mut HashMap<(usize, usize), &'a Func>) {
    match &e.0 {
        Expr::Lambda(f) => {
            out.insert((e.1.start, e.1.end), f);
            collect_lambdas_block(&f.body, out);
        }
        Expr::Unary(_, inner)
        | Expr::Cast { inner, .. }
        | Expr::Try(inner)
        | Expr::Own(inner)
        | Expr::MutOf(inner)
        | Expr::Deref(inner)
        | Expr::AddrOf { inner, .. }
        | Expr::PtrCast { inner, .. }
        | Expr::DerefIncDec { target: inner, .. } => {
            collect_lambdas_expr(inner, out)
        }
        Expr::Match { value, arms } => {
            collect_lambdas_expr(value, out);
            for arm in arms {
                collect_lambdas_block(&arm.body, out);
            }
        }
        Expr::Tuple(items) | Expr::Array(items) => {
            for i in items {
                collect_lambdas_expr(i, out);
            }
        }
        Expr::ArrayRepeat { value, .. } => collect_lambdas_expr(value, out),
        Expr::Index { base, index } => {
            collect_lambdas_expr(base, out);
            collect_lambdas_expr(index, out);
        }
        Expr::Slice { base, lo, hi, .. } => {
            collect_lambdas_expr(base, out);
            collect_lambdas_expr(lo, out);
            collect_lambdas_expr(hi, out);
        }
        Expr::Binary(l, _, r) => {
            collect_lambdas_expr(l, out);
            collect_lambdas_expr(r, out);
        }
        Expr::Ternary(c, a, b) => {
            collect_lambdas_expr(c, out);
            collect_lambdas_expr(a, out);
            collect_lambdas_expr(b, out);
        }
        Expr::Call(callee, args) => {
            collect_lambdas_expr(callee, out);
            for a in args {
                collect_lambdas_expr(a, out);
            }
        }
        Expr::Variant { args: VariantArgs::Tuple(items, _), .. } => {
            for i in items {
                collect_lambdas_expr(i, out);
            }
        }
        Expr::StructLit { fields, .. } | Expr::Variant { args: VariantArgs::Named(fields), .. } => {
            for (_, v) in fields {
                collect_lambdas_expr(v, out);
            }
        }
        Expr::Field { base, .. } => collect_lambdas_expr(base, out),
        Expr::MethodCall { recv, args, .. } => {
            collect_lambdas_expr(recv, out);
            for a in args {
                collect_lambdas_expr(a, out);
            }
        }
        _ => {}
    }
}

/// An index as a number (negative indexes are reported by the caller).
fn index_value(v: Value) -> i128 {
    match v {
        Value::Int(i, _) => i,
        Value::UInt(u, _) => u.min(i128::MAX as u128) as i128,
        _ => unreachable!("checker guarantees an integer index"),
    }
}

fn out_of_bounds(span: &Span, what: String, len: usize) -> Diag {
    let mut d = runtime_error(span, format!("{what} is out of bounds: the array has {len} element{}", if len == 1 { "" } else { "s" }));
    d.label(if len == 0 {
        "it has no elements".to_string()
    } else {
        format!("valid indexes are 0 to {}", len - 1)
    });
    d
}

fn runtime_error(span: &Span, msg: impl Into<String>) -> Diag {
    Diag::new(span.clone(), msg)
}

fn overflow(span: &Span, t: Type) -> Diag {
    let mut d = runtime_error(span, format!("integer overflow: the result does not fit into {t}"));
    d.label("overflow here");
    d
}

/// Bit width of an integer type (`isize`/`usize` are 64-bit).
fn int_bits(t: Type) -> u32 {
    match t {
        Type::I8 | Type::U8 => 8,
        Type::I16 | Type::U16 => 16,
        Type::I32 | Type::U32 => 32,
        Type::I64 | Type::U64 | Type::Isize | Type::Usize => 64,
        _ => 128,
    }
}

/// `(T)x` – like Rust `as`: integer to integer keeps the low bits (wraps),
/// float to integer drops the fraction and saturates at the type's
/// minimum/maximum (NaN gives 0), to a float rounds to the nearest value,
/// `bool` to an integer gives 0 or 1.
fn cast(v: Value, to: Type) -> Value {
    // An enum is its number (of the enum's number type).
    let v = match v {
        Value::Enum(e, i, _) => {
            let n = e.variants[i].value;
            if e.repr.is_signed_int() {
                Value::Int(n, e.repr)
            } else {
                Value::UInt(n as u128, e.repr)
            }
        }
        v => v,
    };
    if to == Type::Bool {
        return v; // only `bool` -> `bool` gets here
    }
    if to == Type::Char {
        // `char` -> `char` or `u8` -> `char`.
        return match v {
            Value::UInt(u, _) => Value::Char(u as u8 as char),
            v => v,
        };
    }
    if to.is_float() {
        let f = match v {
            Value::Int(i, _) => i as f64,
            Value::UInt(u, _) => u as f64,
            Value::Float(f, _) => f,
            _ => unreachable!("checker allows only numbers"),
        };
        return Value::Float(round(f, to), to);
    }
    // Integer target.
    let bits: u128 = match v {
        Value::Int(i, _) => i as u128,
        Value::UInt(u, _) => u,
        Value::Bool(b) => b as u128,
        Value::Char(c) => c as u128,
        Value::Float(f, _) => {
            return if to.is_signed_int() {
                let (min, max) = to.signed_bounds();
                Value::Int((f as i128).clamp(min, max), to)
            } else {
                Value::UInt((f as u128).min(to.unsigned_max()), to)
            };
        }
        _ => unreachable!("checker allows only numbers and bool"),
    };
    let width = int_bits(to);
    let low = if width == 128 { bits } else { bits & ((1u128 << width) - 1) };
    if to.is_signed_int() {
        let shift = 128 - width;
        Value::Int(((low << shift) as i128) >> shift, to)
    } else {
        Value::UInt(low, to)
    }
}

fn round(v: f64, t: Type) -> f64 {
    if t == Type::F32 {
        v as f32 as f64
    } else {
        v
    }
}

fn compare(op: BinOp, o: Ordering) -> bool {
    match op {
        BinOp::Eq => o == Ordering::Equal,
        BinOp::Ne => o != Ordering::Equal,
        BinOp::Lt => o == Ordering::Less,
        BinOp::Gt => o == Ordering::Greater,
        BinOp::Le => o != Ordering::Greater,
        BinOp::Ge => o != Ordering::Less,
        _ => unreachable!(),
    }
}

/// `&`, `|`, `^` on the bits (a signed value is sign-extended, so the result stays in range).
fn bits_op(op: BinOp, x: u128, y: u128) -> u128 {
    match op {
        BinOp::BitAnd => x & y,
        BinOp::BitOr => x | y,
        _ => x ^ y,
    }
}

/// `x << n`, `x >> n` like Rust: bits moved out are lost; `>>` of a signed
/// number keeps the sign. `n` outside `0 .. bits - 1` stops the program.
fn shift(a: Value, op: BinOp, b: Value, span: &Span) -> RResult<Value> {
    let n: i128 = match b {
        Value::Int(n, _) => n,
        Value::UInt(n, _) => n.min(1000) as i128,
        _ => unreachable!("checker guarantees an integer"),
    };
    let t = match &a {
        Value::Int(_, t) | Value::UInt(_, t) => *t,
        _ => unreachable!("checker guarantees an integer"),
    };
    let bits = int_bits(t);
    if n < 0 || n >= bits as i128 {
        let mut d = runtime_error(span, format!("shift by {n} bits: `{t}` has only {bits} bits"));
        d.label(format!("the shift must be 0 to {}", bits - 1));
        return Err(d);
    }
    let n = n as u32;
    Ok(match a {
        Value::Int(x, t) => {
            let v = if op == BinOp::Shl { x.wrapping_shl(n) } else { x >> n };
            // Keep the low `bits` bits, sign-extended.
            let k = 128 - bits;
            Value::Int(if k == 0 { v } else { (v << k) >> k }, t)
        }
        Value::UInt(x, t) => {
            let v = if op == BinOp::Shl { x.wrapping_shl(n) } else { x >> n };
            Value::UInt(if bits == 128 { v } else { v & ((1u128 << bits) - 1) }, t)
        }
        _ => unreachable!(),
    })
}

fn signed(v: Option<i128>, t: Type, span: &Span) -> RResult<Value> {
    let (min, max) = t.signed_bounds();
    match v {
        Some(v) if v >= min && v <= max => Ok(Value::Int(v, t)),
        _ => Err(overflow(span, t)),
    }
}

fn unsigned(v: Option<u128>, t: Type, span: &Span) -> RResult<Value> {
    match v {
        Some(v) if v <= t.unsigned_max() => Ok(Value::UInt(v, t)),
        _ => Err(overflow(span, t)),
    }
}

impl<'a> Interpreter<'a> {
    fn call_func(
        &mut self,
        f: &Func,
        this: Option<Value>,
        args: Vec<Value>,
        call_span: &Span,
    ) -> RResult<Value> {
        if self.depth >= MAX_CALL_DEPTH {
            return Err(runtime_error(
                call_span,
                format!("stack overflow: more than {MAX_CALL_DEPTH} nested calls"),
            ));
        }
        self.depth += 1;
        // The constant parameters of a generic function: from the call (`fill<5>`,
        // found by the checker), or from the lengths of `this` (methods).
        let mut env = self.next_env.take().unwrap_or_default();
        let captures = std::mem::take(&mut self.next_captures);
        let of_trait = self.trait_params.get(&(f as *const Func)).filter(|_| self.info.trait_calls.contains(&(call_span.start, call_span.end)));
        let key = (call_span.start, call_span.end);
        if let Some(list) = self.global_args.and_then(|a| a.get(&key)).or_else(|| self.info.generic_args.get(&key)) {
            for (n, a) in list {
                if !self.knows_arg(a) {
                    continue;
                }
                let v = self.const_value(a);
                // `visitMap<A>` of the trait is `visitMap<M>` in this impl (also `A::Error`).
                let (name, rest) = n.split_at(n.find("::").or(n.find(SIZE_MARK)).unwrap_or(n.len()));
                let n = match of_trait.and_then(|names| names.iter().find(|(_, t)| t == name)) {
                    Some((here, _)) => format!("{here}{rest}"),
                    None => n.clone(),
                };
                env.entry(n).or_insert(v);
            }
        }
        self.genv.push(env);
        // `Args... args`: the values after the fixed parameters are one tuple.
        let mut args = args;
        let pack = f.params.last().filter(|p| p.pack).map(|p| p.name.0.clone());
        if pack.is_some() {
            let rest = args.split_off((f.params.len() - 1).min(args.len()));
            let rest: Vec<Value> = rest.into_iter().map(|v| self.unowned(v)).collect();
            args.push(Value::Tuple(rest));
        }
        // A `String` lent to a `string` parameter is read as its text.
        let mut texts = Vec::with_capacity(args.len());
        for (p, v) in f.params.iter().zip(args) {
            let is_str = matches!(&p.ty.0, TypeExpr::Named { name, .. } if name == "string");
            texts.push(if is_str { self.as_text(v)? } else { v });
        }
        let args = texts;
        // A parameter that only borrows never cleans up its value: the caller
        // owns it (a temporary value is lent by the call site, see `lend_temp`).
        let args: Vec<Value> = f
            .params
            .iter()
            .zip(args)
            .map(|(p, v)| if p.mode == Mode::Own || p.pack { v } else { self.unowned(v) })
            .collect();
        // `&mut T p` keeps a pointer, `mut T p` the caller's variable.
        let mut args = args;
        for (p, v) in f.params.iter().zip(&mut args) {
            let x = std::mem::replace(v, Value::Void);
            *v = match &p.ty.0 {
                TypeExpr::Ptr { amp: true, .. } => self.as_ptr(x, &p.name.0),
                _ if p.mode == Mode::Mut => self.as_ref(x, call_span)?,
                _ => x,
            };
        }
        let this = match this {
            Some(t) if !self.own_receivers.contains(&(f as *const Func)) => Some(self.unowned(t)),
            t => t,
        };
        if f.c_abi {
            self.genv.pop();
            self.depth -= 1;
            let name = f.name.0.rsplit("::").next().unwrap_or(&f.name.0);
            // The standard library's runtime functions (`std::term`, `std::time`).
            if f.name.0.starts_with("std::") {
                if name == "flint_thread_wait" {
                    return self.thread_wait(args, call_span);
                }
                if name == "flint_thread_panicking" {
                    return Ok(Value::Bool(self.panicking));
                }
                if let Some(v) = self.runtime_fn(name, args) {
                    return Ok(v);
                }
                if name.starts_with("flint_thread_") {
                    return Err(runtime_error(
                        call_span,
                        "the interpreter does not run threads yet; `flint run` without `--interp` (or `flint build`) runs them in a native program".to_string(),
                    ));
                }
                return Err(runtime_error(call_span, format!("the interpreter has no runtime function `{name}`")));
            }
            return Err(runtime_error(
                call_span,
                format!("`{name}` is a C function; C functions run only in a native program (`flint run` without `--interp`, or `flint build`)"),
            ));
        }
        if f.intrinsic {
            let env = self.genv.pop();
            let size_type = env.as_ref().and_then(|e| known_param(e, &size_param("T")));
            // The bytes of one `T` (`alloc<T>`), when they are counted.
            let elem = env.and_then(|e| self.info.rt_sizes.get(self.info.rt_enums.get(*e.get("T")? as usize)?).copied());
            self.depth -= 1;
            let name = f.name.0.rsplit("::").next().unwrap_or(&f.name.0);
            if name.starts_with("text") {
                return self.text_intrinsic(name, args, call_span);
            }
            if f.name.0 == "std::heap::writerString" {
                let Some(Value::Str(t)) = args.into_iter().next().map(deref) else { unreachable!("checker guarantees a writer") };
                return self.new_string(t, call_span);
            }
            if f.name.0.starts_with("std::fmt::") || f.name.0.starts_with("std::console::") {
                return self.fmt_intrinsic(name, args, call_span);
            }
            if f.name.0.starts_with("std::alloc::") {
                return self.alloc_intrinsic(name, args, elem, call_span);
            }
            if f.name.0 == "std::mem::sizeOf" {
                let t = size_type.map(|id| self.rt_name(id)).unwrap_or_default();
                let sizes = self.sizes.get_or_init(|| crate::native::TypeSizes::new(self.program, self.info));
                return match sizes.size_of(&t) {
                    Some(n) => Ok(Value::UInt(n as u128, Type::Usize)),
                    None if t.is_empty() => Err(runtime_error(call_span, "the interpreter does not know the type here; the native compiler does (`flint run`)".to_string())),
                    None => Err(runtime_error(call_span, format!("the interpreter does not know the size of `{t}`; the native compiler does (`flint run`)"))),
                };
            }
            if f.name.0.starts_with("std::ptr::") {
                return self.ptr_intrinsic(name, args, call_span);
            }
            if f.name.0 == "std::panic::tryCall" {
                return self.try_call(args, call_span);
            }
            if name.ends_with("WithOverflow") {
                return with_overflow(name, args, call_span);
            }
            return self.atomic_intrinsic(name, args, call_span);
        }
        let saved = std::mem::take(&mut self.scopes);
        self.packs.push(pack);
        self.pack_type.push(f.params.last().filter(|p| p.pack).map(|p| pack_type_name(&p.ty.0)));
        let mut frame = Scope::default();
        for (n, v) in captures {
            frame.insert(n, slot(v));
        }
        if let Some(t) = this {
            frame.insert("this".to_string(), slot(t));
        }
        for (p, v) in f.params.iter().zip(args) {
            frame.insert(p.name.0.clone(), slot(v));
        }
        self.scopes.push(frame);

        // `req` is checked at every call here, proven or not; what does not hold is
        // the caller's mistake.
        let checked = self.exec_block(&f.checks).map_err(|mut d| {
            d.span = call_span.clone();
            d
        });
        let mut result = match checked {
            Ok(_) => self.exec_block(&f.body),
            e => e,
        };
        // The parameters the function owns are cleaned up when it ends.
        let frame = self.scopes.pop().expect("the frame");
        result = self.clean(result, |i| i.drop_scope(frame));

        // `#[trackCaller]`: an error in this function itself (not in the ones it
        // calls) is reported where it was called.
        if let (true, Err(d)) = (f.track_caller, &mut result) {
            let own = f.body.first().map_or(0, |s| s.1.start)..f.body.last().map_or(0, |s| s.1.end);
            if own.contains(&d.span.start) {
                d.span = call_span.clone();
            }
        }

        self.scopes = saved;
        self.packs.pop();
        self.pack_type.pop();
        self.genv.pop();
        self.depth -= 1;
        let result = match result {
            // `try` met an `Err`: it becomes the result of this function.
            Err(_) if self.propagating.is_some() => {
                return Ok(self.propagating.take().unwrap());
            }
            r => r,
        };
        match result? {
            Flow::Return(v) => Ok(v),
            // `break` / `continue` never leave a loop (the checker makes sure).
            Flow::Normal | Flow::Break | Flow::Continue => Ok(Value::Void),
        }
    }

    /// The value of a constant (or `Enum` type) argument in the current function.
    fn const_value(&self, a: &ConstArg) -> i128 {
        match a {
            ConstArg::Value(v) => *v,
            ConstArg::Param(p) => self.genv.last().and_then(|e| known_param(e, p)).unwrap_or(0),
            ConstArg::Type(name, types, lens) => {
                let env = self.genv.last();
                let get = |n: &String| env.and_then(|e| known_param(e, n)).unwrap_or(0);
                let values: Vec<(&String, String)> = types.iter().map(|n| (n, self.rt_name(get(n)))).chain(lens.iter().map(|n| (n, get(n).to_string()))).collect();
                self.rt_number(&replace_words(name, |w| values.iter().find(|(n, _)| *n == w).map(|v| v.1.as_str())))
            }
        }
    }

    /// Whether the current function knows the parameters an argument is made of.
    fn knows_arg(&self, a: &ConstArg) -> bool {
        let has = |p: &String| self.genv.last().is_some_and(|e| known_param(e, p).is_some());
        match a {
            ConstArg::Value(_) => true,
            ConstArg::Param(p) => has(p),
            ConstArg::Type(_, types, lens) => types.iter().chain(lens).all(has),
        }
    }

    /// `Color::count()`, `E::fromIndex(i)`.
    fn enum_static(&mut self, args: &[Spanned<Expr>], span: &Span) -> RResult<Value> {
        let (method, src, is_param) = self.info.enum_statics[&(span.start, span.end)].clone();
        let name = if is_param {
            let id = self.genv.last().and_then(|e| e.get(&src)).copied().unwrap_or(0);
            self.rt_name(id)
        } else {
            src
        };
        let e = self.enums[&name].clone();
        if method == "count" {
            return Ok(Value::UInt(e.variants.len() as u128, Type::Usize));
        }
        let i = index_value(deref(self.eval(&args[0])?));
        if i < 0 || i >= e.variants.len() as i128 {
            let mut d = runtime_error(span, format!("{} has no variant at index {i}", e.name));
            d.label(format!("valid indexes are 0 to {}", e.variants.len() as i128 - 1));
            return Err(d);
        }
        Ok(Value::Enum(e, i as usize, Vec::new()))
    }

    fn exec_block(&mut self, block: &Block) -> RResult<Flow> {
        self.scopes.push(Scope::default());
        let mut result = Ok(Flow::Normal);
        for (stmt, _) in block {
            let mark = self.temps.len();
            let r = match self.exec_stmt(stmt) {
                // An arm of a `match` inside an expression left it.
                Err(e) => self.jump.take().ok_or(e),
                r => r,
            };
            let r = self.clean(r, |i| i.drop_temps(mark));
            match r {
                Ok(Flow::Normal) => {}
                other => {
                    result = other;
                    break;
                }
            }
        }
        self.end_scope(result)
    }

    /// Leaves the innermost scope: its variables' values are cleaned up, also
    /// when `try` passes an error on and after a panic.
    fn end_scope(&mut self, result: RResult<Flow>) -> RResult<Flow> {
        let scope = self.scopes.pop().expect("a scope");
        self.clean(result, |i| i.drop_scope(scope))
    }

    /// Cleans up with `f` on the way out with `result`. A panic while cleaning up after
    /// a panic ends the program: from then on nothing is cleaned up.
    fn clean<T>(&mut self, result: RResult<T>, f: impl FnOnce(&mut Self) -> RResult<()>) -> RResult<T> {
        if self.ended {
            return result;
        }
        let passing_on = result.is_err() && (self.propagating.is_some() || self.jump.is_some());
        let before = self.panicking;
        self.panicking |= result.is_err() && !passing_on;
        let cleaned = f(self);
        self.panicking = before;
        match (cleaned, result) {
            (Ok(()), result) => result,
            (Err(e), result) if result.is_ok() || passing_on => {
                self.propagating = None;
                self.jump = None;
                Err(e)
            }
            (Err(mut second), _) => {
                self.ended = true;
                second.help("this panic came while cleaning up after another one, so the program ends");
                Err(second)
            }
        }
    }

    /// `e` stopped the making of a larger value: its parts made so far are cleaned up.
    fn give_up<T>(&mut self, parts: Vec<Value>, e: Diag) -> RResult<T> {
        self.clean(Err(e), |i| {
            let mut r = Ok(());
            for v in parts.into_iter().rev() {
                r = r.and(i.drop_value(v, &(0..0)));
            }
            r
        })
    }

    fn run_for(
        &mut self,
        init: &[Spanned<Stmt>],
        cond: Option<&Spanned<Expr>>,
        step: &[Spanned<Stmt>],
        body: &Block,
    ) -> RResult<Flow> {
        for (s, _) in init {
            self.exec_stmt(s)?;
        }
        loop {
            if let Some(c) = cond {
                if !self.eval_cond(c)? {
                    break;
                }
            }
            match self.exec_block(body)? {
                Flow::Return(v) => return Ok(Flow::Return(v)),
                Flow::Break => break,
                Flow::Normal | Flow::Continue => {}
            }
            for (s, _) in step {
                self.exec_stmt(s)?;
            }
        }
        Ok(Flow::Normal)
    }

    /// Runs the body once for every value; `x` is bound in its own scope.
    fn run_round(&mut self, var: &str, v: Value, body: &Block) -> RResult<Option<Flow>> {
        let mut scope = Scope::default();
        scope.insert(var.to_string(), slot(v));
        self.scopes.push(scope);
        let flow = self.exec_block(body);
        let flow = self.end_scope(flow);
        Ok(match flow? {
            Flow::Return(v) => Some(Flow::Return(v)),
            Flow::Break => Some(Flow::Normal),
            Flow::Normal | Flow::Continue => None,
        })
    }

    /// Whether `name` is the pack parameter of the running call.
    fn is_pack(&self, name: &str) -> bool {
        self.packs.last().is_some_and(|p| p.as_deref() == Some(name))
    }

    /// The value of a variable as it is stored (a borrow stays a borrow).
    fn read_var(&self, name: &str) -> Value {
        let slot = self.find_slot(name).expect("checker guarantees the variable");
        let v = slot.borrow().clone();
        v
    }

    fn run_foreach(&mut self, var: &Spanned<String>, iter: &ForeachIter, body: &Block) -> RResult<Flow> {
        match iter {
            ForeachIter::Range { lo, hi, inclusive } => {
                let lo = deref(self.eval(lo)?);
                let hi = deref(self.eval(hi)?);
                let t = match &lo {
                    Value::Int(_, t) | Value::UInt(_, t) => *t,
                    _ => unreachable!("checker guarantees integers"),
                };
                // As a `u128` in the same order (also at both ends of `i128` and `u128`).
                const HALF: u128 = 1 << 127;
                let place = |v: Value| match v {
                    Value::Int(i, _) => i as u128 ^ HALF,
                    Value::UInt(u, _) => u,
                    _ => unreachable!("checker guarantees integers"),
                };
                let (mut i, hi) = (place(lo), place(hi));
                while if *inclusive { i <= hi } else { i < hi } {
                    let v = if t.is_signed_int() { Value::Int((i ^ HALF) as i128, t) } else { Value::UInt(i, t) };
                    if let Some(f) = self.run_round(&var.0, v, body)? {
                        return Ok(f);
                    }
                    let Some(n) = i.checked_add(1) else { break };
                    i = n;
                }
            }
            ForeachIter::Items((Expr::Var(n), _)) if self.is_pack(n) => {
                let Value::Tuple(items) = deref(self.read_var(n)) else { unreachable!("a pack is a tuple") };
                let tname = self.pack_type.last().cloned().flatten();
                for (k, v) in items.into_iter().enumerate() {
                    // `Args` stands for the type of this value.
                    if let Some(t) = &tname {
                        if let Some(types) = self.known.last_mut() {
                            if let Some(this) = types.get(&format!("{t}#{k}")).cloned() {
                                types.insert(t.clone(), this);
                            }
                        }
                        if let Some(id) = self.genv.last().and_then(|e| e.get(&format!("{t}#{k}"))).copied() {
                            self.genv.last_mut().unwrap().insert(t.clone(), id);
                        }
                        if let Some(id) = self.genv.last().and_then(|e| e.get(&size_param(&format!("{t}#{k}")))).copied() {
                            self.genv.last_mut().unwrap().insert(size_param(t), id);
                        }
                    }
                    let before = std::mem::replace(&mut self.pack_item, tname.clone().map(|t| (t, v.clone())));
                    let r = self.run_round(&var.0, v, body);
                    self.pack_item = before;
                    if let Some(f) = r? {
                        return Ok(f);
                    }
                }
            }
            ForeachIter::Items(e) => {
                let (s, path, start, len) = self.view(e)?;
                let borrow = self.info.borrows.contains(&(var.1.start, var.1.end));
                // Copies are taken before the loop starts; borrows point into the array.
                let values: Vec<Value> = if borrow {
                    (start..start + len)
                        .map(|i| {
                            let mut p = path.clone();
                            p.push(i);
                            Value::Ref(s.clone(), p)
                        })
                        .collect()
                } else {
                    match at(&s.borrow(), &path) {
                        Value::Array(items) => items[start..start + len].to_vec(),
                        _ => unreachable!("a window is always in an array"),
                    }
                };
                for v in values {
                    if let Some(f) = self.run_round(&var.0, v, body)? {
                        return Ok(f);
                    }
                }
            }
        }
        Ok(Flow::Normal)
    }

    /// Runs the arm of a `match` that fits the value.
    fn run_match(&mut self, value: &Spanned<Expr>, arms: &[MatchArm]) -> RResult<Flow> {
        // Where the value is: a borrow leads to it, a new value gets its own slot.
        let (s, path, temp) = match self.eval(value)? {
            Value::Ref(s, path) => (s, path, false),
            v => (slot(v), Vec::new(), true),
        };
        let v = at(&s.borrow(), &path).clone();
        let mut scope = Scope::default();
        let arm = match v {
            Value::Result(ok, payload) => {
                let case = if ok { "Ok" } else { "Err" };
                let (arm, pat) = arms.iter().find_map(|a| Some((a, a.pattern_for(case)?))).expect("checker guarantees both cases");
                if let PatBinds::Tuple(names) = &pat.bindings {
                    if names[0].0 != "_" {
                        scope.insert(names[0].0.clone(), slot(*payload));
                        // The name owns the value now.
                        *s.borrow_mut() = Value::Result(ok, Box::new(Value::Void));
                    }
                }
                arm
            }
            Value::Enum(e, i, data) => {
                let variant = &e.variants[i];
                let (arm, pat) = arms.iter().find_map(|a| Some((a, a.pattern_for(&variant.name)?))).expect("checker guarantees every variant is handled");
                let names: Vec<(&Spanned<String>, usize)> = match &pat.bindings {
                    PatBinds::None => Vec::new(),
                    PatBinds::Tuple(names) => names.iter().enumerate().map(|(i, n)| (n, i)).collect(),
                    PatBinds::Named(names) => names
                        .iter()
                        .filter(|n| n.0 != "_")
                        .map(|n| {
                            let fields = variant.fields.as_ref().expect("checker guarantees named fields");
                            (n, fields.iter().position(|f| *f == n.0).expect("checker guarantees the field"))
                        })
                        .collect(),
                };
                for (name, index) in names {
                    if name.0 == "_" {
                        continue;
                    }
                    // A borrowed value is lent to the names; otherwise they get the data.
                    let bound = if self.is_borrow_site(&name.1) {
                        let mut p = path.clone();
                        p.push(index);
                        Value::Ref(s.clone(), p)
                    } else {
                        if temp {
                            // The name owns this part of the temporary value now.
                            let mut p = path.clone();
                            p.push(index);
                            *at_mut(&mut s.borrow_mut(), &p) = Value::Void;
                        }
                        data[index].clone()
                    };
                    let key = (name.1.start, name.1.end);
                    let bound = if self.info.amp_uses.contains(&key) {
                        self.as_ptr(bound, &name.0)
                    } else if self.info.kept_borrows.contains(&key) {
                        self.as_ref(bound, &name.1)?
                    } else {
                        bound
                    };
                    scope.insert(name.0.clone(), slot(bound));
                }
                arm
            }
            _ => unreachable!("checker guarantees a Result or an enum"),
        };
        self.scopes.push(scope);
        let flow = self.exec_block(&arm.body);
        let flow = self.end_scope(flow);
        if temp {
            // What is left of a temporary value is cleaned up after the match.
            let rest = std::mem::replace(&mut *s.borrow_mut(), Value::Void);
            return self.clean(flow, |i| i.drop_value(rest, &value.1));
        }
        flow
    }

    /// `match` with a value: the arm that fits gives it, or leaves by `return`, `break`
    /// or `continue`.
    fn eval_match(&mut self, value: &Spanned<Expr>, arms: &[MatchArm], span: &Span) -> RResult<Value> {
        let flow = self.run_match(value, arms);
        let given = self.arm_value.take();
        match flow {
            Ok(Flow::Normal) => Ok(given.expect("checker guarantees a value")),
            Ok(jump) => {
                // Unwinds to the statement, which goes on with the jump (see `exec_block`).
                self.jump = Some(jump);
                Err(runtime_error(span, "an arm of `match` leaves"))
            }
            Err(e) => {
                // (a clean-up at the end of the arm panicked)
                match given {
                    Some(v) => self.give_up(vec![v], e),
                    None => Err(e),
                }
            }
        }
    }

    fn exec_stmt(&mut self, stmt: &Stmt) -> RResult<Flow> {
        match stmt {
            Stmt::Asm { template, .. } => {
                return Err(runtime_error(
                    &template.1,
                    "`asm` runs only in a native program (`flint run` without `--interp`, or `flint build`)",
                ));
            }
            Stmt::Let { name, value, .. } | Stmt::Const { name, value, .. } => {
                let v = self.eval(value)?;
                self.scopes.last_mut().unwrap().insert(name.0.clone(), slot(v));
            }
            Stmt::LetTuple { names, value } => {
                let Value::Tuple(items) = deref(self.eval(value)?) else {
                    unreachable!("checker guarantees a tuple")
                };
                let scope = self.scopes.last_mut().unwrap();
                let mut unnamed = Vec::new();
                for ((_, name), v) in names.iter().zip(items) {
                    if name.0 != "_" {
                        scope.insert(name.0.clone(), slot(v));
                    } else {
                        unnamed.push(v);
                    }
                }
                // Nobody keeps the elements taken as `_`: they are cleaned up at once.
                for v in unnamed {
                    self.drop_value(v, &value.1)?;
                }
            }
            Stmt::Match { value, arms } => return self.run_match(value, arms),
            Stmt::Assign { target, value } if self.globals.contains_key(&target.root.0) && target.is_plain_var() && self.find_local(&target.root.0).is_none() => {
                // A `mut` global always owns its value.
                let v = deref(self.eval(value)?);
                let old = std::mem::replace(&mut *self.globals[&target.root.0].borrow_mut(), v);
                self.drop_value(old, &target.root.1)?;
            }
            Stmt::Assign { target, value } => {
                let v = self.eval(value)?;
                let root = &target.root.1;
                let through = self.info.write_through.contains(&(root.start, root.end));
                // The old value (when the variable owns it) is cleaned up.
                let old = if target.is_plain_var() && !through {
                    // The variable itself gets a new value or a new borrow;
                    // what it pointed to before is not touched.
                    std::mem::replace(&mut *self.slot_of(&target.root.0).borrow_mut(), v)
                } else if self.info.kept_borrows.contains(&(value.1.start, value.1.end)) {
                    // `e.p = mut other;` with `&'a mut Player p;`: the field borrows `other` now.
                    let Some(Seg::Field(f)) = target.path.last() else { unreachable!("checker guarantees a field") };
                    let parent = Place { root: target.root.clone(), path: target.path[..target.path.len() - 1].to_vec() };
                    let (s, mut path) = self.place_ref(&parent)?;
                    let index = self.field_index(at(&s.borrow(), &path), &f.0);
                    path.push(index);
                    let old = std::mem::replace(at_mut(&mut s.borrow_mut(), &path), v);
                    old
                } else {
                    // A field, an element, or the caller's variable behind a `mut` parameter.
                    let (s, path) = self.place_ref(target)?;
                    self.union_written(&s, &path);
                    let old = std::mem::replace(at_mut(&mut s.borrow_mut(), &path), v);
                    old
                };
                self.drop_value(old, &target.root.1)?;
            }
            Stmt::If {
                cond,
                then_block,
                else_block,
            } => {
                if self.eval_cond(cond)? {
                    return self.exec_block(then_block);
                } else if let Some(b) = else_block {
                    return self.exec_block(b);
                }
            }
            Stmt::While { cond, body } => {
                while self.eval_cond(cond)? {
                    match self.exec_block(body)? {
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        Flow::Break => break,
                        Flow::Normal | Flow::Continue => {}
                    }
                }
            }
            Stmt::DoWhile { body, cond } => loop {
                match self.exec_block(body)? {
                    Flow::Return(v) => return Ok(Flow::Return(v)),
                    Flow::Break => break,
                    Flow::Normal | Flow::Continue => {}
                }
                if !self.eval_cond(cond)? {
                    break;
                }
            },
            Stmt::For {
                init,
                cond,
                step,
                body,
            } => {
                // The variables of `init` live in their own scope around the loop.
                self.scopes.push(Scope::default());
                let flow = self.run_for(init, cond.as_ref(), step, body);
                return self.end_scope(flow);
            }
            Stmt::Foreach { var, iter, body, .. } => return self.run_foreach(var, iter, body),
            // `i32 x;` – the checker makes sure it is set before it is read.
            Stmt::Uninit { name, .. } => {
                self.scopes.last_mut().unwrap().insert(name.0.clone(), slot(Value::Void));
            }
            Stmt::Break => return Ok(Flow::Break),
            Stmt::Continue => return Ok(Flow::Continue),
            Stmt::Return(value) => {
                let v = match value {
                    Some(e) => self.eval(e)?,
                    None => Value::Void,
                };
                return Ok(Flow::Return(v));
            }
            Stmt::Expr(e) => {
                // A value nobody keeps is cleaned up at once.
                let v = self.eval(e)?;
                if is_fresh(&e.0) {
                    self.drop_value(v, &e.1)?;
                }
            }
            Stmt::Value(e) => {
                let v = self.eval(e)?;
                self.arm_value = Some(v);
            }
            Stmt::DerefAssign { target, value } => {
                let v = deref(self.eval(value)?);
                let (s, path) = self.expr_ref(target)?;
                let old = std::mem::replace(at_mut(&mut s.borrow_mut(), &path), v);
                self.drop_value(old, &target.1)?;
            }
            Stmt::Unsafe(body) | Stmt::Block(body) => return self.exec_block(body),
            // Ran when the program was compiled.
            Stmt::ConstBlock(_) | Stmt::Func(_) => {}
        }
        Ok(Flow::Normal)
    }

    // ----- pointers ---------------------------------------------------------

    /// A pointer to a location. A location inside an array becomes a pointer to
    /// that element, so that `p + 1` reaches the next one.
    fn ptr_to(&self, (s, path): (Slot, Vec<usize>), name: Rc<str>) -> Value {
        let in_array = !path.is_empty() && matches!(at(&s.borrow(), &path[..path.len() - 1]), Value::Array(_));
        let (path, index) = if in_array {
            let i = *path.last().unwrap() as i128;
            (path[..path.len() - 1].to_vec(), Some(i))
        } else {
            (path, None)
        };
        Value::Ptr(Ptr::Var {
            slot: Rc::downgrade(&s),
            path,
            index,
            off: 0,
            name,
            view: None,
        })
    }

    /// Where a pointer points: a runtime error when the variable no longer
    /// exists, the pointer left its array, or it holds a fixed address.
    fn ptr_target(&self, p: Value, span: &Span) -> RResult<(Slot, Vec<usize>)> {
        let p = match deref(p) {
            Value::Ptr(p) => p,
            // `*s` with a `&T[]`: the slice itself.
            v @ Value::Slice(..) => return Ok((slot(v), Vec::new())),
            _ => unreachable!("checker guarantees a pointer"),
        };
        match p {
            Ptr::Addr(a, _) => {
                let mut d = runtime_error(span, format!("cannot use the fixed address 0x{a:X} in the interpreter"));
                d.label("the interpreter has no real memory");
                d.help("pointers made from numbers (`(u32*)0x40021000`) work only in a compiled program; here they can only be stored, moved and compared");
                Err(d)
            }
            Ptr::Var { slot, path, index, off, name, view } => {
                if let Some((real, shown)) = view {
                    let mut d = runtime_error(span, format!("the pointer to `{name}` was cast to point to `{}`, but `{name}` holds `{}`", self.type_name(shown), self.type_name(real)));
                    d.label("the interpreter has no real memory");
                    d.help(format!("reading a value as another type works only in a compiled program (`flint build`); in the interpreter cast the pointer back to point to `{}` first", self.type_name(real)));
                    return Err(d);
                }
                let Some(s) = slot.upgrade() else {
                    let mut d = runtime_error(span, format!("the pointer points to `{name}`, which no longer exists"));
                    d.label("dangling pointer");
                    d.help(format!("`{name}` ended with the block or function it was declared in; a pointer must not be used after that"));
                    return Err(d);
                };
                // The variable may hold something else by now (e.g. a borrow).
                let mut ok = true;
                {
                    let data = s.borrow();
                    let mut v: &Value = &data;
                    for &i in &path {
                        v = match v {
                            Value::Struct(_, f) | Value::Tuple(f) | Value::Array(f) | Value::Enum(_, _, f) if i < f.len() => &f[i],
                            _ => {
                                ok = false;
                                break;
                            }
                        };
                    }
                    if ok {
                        match (index, v) {
                            (Some(i), Value::Array(items)) => {
                                if i < 0 || i >= items.len() as i128 {
                                    let len = items.len();
                                    let mut d = runtime_error(span, format!("the pointer is outside of the array `{name}`: element {i}, but it has {len} element{}", if len == 1 { "" } else { "s" }));
                                    d.label("moved too far with `+` / `-`");
                                    d.help(if len == 0 { "the array has no elements".to_string() } else { format!("valid elements are 0 to {}", len - 1) });
                                    return Err(d);
                                }
                            }
                            (Some(_), _) => ok = false,
                            (None, _) if off != 0 => {
                                let mut d = runtime_error(span, format!("the pointer was moved {off} element{} away from `{name}`, which is not an array element", if off.abs() == 1 { "" } else { "s" }));
                                d.label("points outside of the variable");
                                d.help("only a pointer to an array element (`&a[0]`) can be moved with `+` / `-`");
                                return Err(d);
                            }
                            (None, _) => {}
                        }
                    }
                }
                if !ok {
                    let mut d = runtime_error(span, format!("the pointer points into `{name}`, which no longer holds the value it pointed to"));
                    d.label("dangling pointer");
                    return Err(d);
                }
                let mut path = path;
                if let Some(i) = index {
                    path.push(i as usize);
                }
                Ok((s, path))
            }
        }
    }

    /// `p[a..<b]`: the elements behind a raw pointer as a slice.
    fn ptr_slice(&mut self, base: &Spanned<Expr>, lo: &Spanned<Expr>, hi: &Spanned<Expr>, inclusive: bool, span: &Span) -> RResult<Value> {
        let p = deref(self.eval(base)?);
        let (l, h) = (index_value(deref(self.eval(lo)?)), index_value(deref(self.eval(hi)?)));
        let end = if inclusive { h + 1 } else { h };
        if l > end {
            let op = if inclusive { ".." } else { "..<" };
            let mut d = runtime_error(span, format!("slice {l}{op}{h} starts after its end"));
            d.label("the start must not be greater than the end");
            return Err(d);
        }
        if l == end {
            // No elements: nothing is read, whatever the pointer holds.
            return Ok(Value::Slice(slot(Value::Array(Vec::new())), Vec::new(), 0, 0));
        }
        let Value::Ptr(p) = p else { unreachable!("checker guarantees a pointer") };
        // The first and the last element must be there.
        let (s, mut path) = self.ptr_target(self.ptr_move(p.clone(), l, span)?, span)?;
        self.ptr_target(self.ptr_move(p.clone(), end - 1, span)?, span)?;
        match p {
            Ptr::Var { index: Some(_), .. } => {
                let start = path.pop().expect("the index of the element");
                Ok(Value::Slice(s, path, start, (end - l) as usize))
            }
            _ => {
                let mut d = runtime_error(span, "the interpreter can make a slice only from a pointer to an element of an array");
                d.label("this points to a single value");
                d.help("this works in a compiled program (`flint run` without `--interp`, or `flint build`)");
                Err(d)
            }
        }
    }

    /// The name of a type of a pointer cast.
    fn type_name(&self, t: Type) -> String {
        self.info.type_names.get(&t).cloned().unwrap_or_default()
    }

    /// `p + n` / `p - n` (n elements further / back).
    fn ptr_move(&self, p: Ptr, n: i128, span: &Span) -> RResult<Value> {
        Ok(Value::Ptr(match p {
            Ptr::Var { view: Some((real, shown)), name, .. } => {
                let mut d = runtime_error(span, format!("the pointer to `{name}` was cast to point to `{}`, but `{name}` holds `{}`", self.type_name(shown), self.type_name(real)));
                d.label("the interpreter cannot move it by elements of another type");
                d.help("this works only in a compiled program (`flint build`)");
                return Err(d);
            }
            Ptr::Var { slot, path, index, off, name, view } => match index {
                Some(i) => Ptr::Var { slot, path, index: Some(i + n), off, name, view },
                None => Ptr::Var { slot, path, index, off: off + n, name, view },
            },
            Ptr::Addr(a, size) => {
                if size == 0 {
                    let mut d = runtime_error(span, "the interpreter does not know the size of this element, so it cannot move the pointer");
                    d.label("pointer to a fixed address");
                    return Err(d);
                }
                let delta = (n as u128).wrapping_mul(size as u128);
                Ptr::Addr(a.wrapping_add(delta) & u64::MAX as u128, size)
            }
        }))
    }

    fn lit_type(&self, span: &Span) -> Type {
        self.info
            .lits
            .get(&(span.start, span.end))
            .copied()
            .unwrap_or(Type::I32)
    }

    fn find_slot(&self, name: &str) -> Option<Slot> {
        self.scopes
            .iter()
            .rev()
            .find_map(|s| s.get(name))
            .or_else(|| self.globals.get(name))
            .cloned()
    }

    fn find_local(&self, name: &str) -> Option<Slot> {
        self.scopes.iter().rev().find_map(|s| s.get(name)).cloned()
    }

    /// The error in the value of a global that could not be computed.
    fn has_value(&self, name: &str) -> RResult<()> {
        self.failed.get(name).map_or(Ok(()), |d| Err(d.clone()))
    }

    fn slot_of(&self, name: &str) -> Slot {
        self.find_slot(name)
            .expect("checker guarantees the variable exists")
    }

    /// Value of a variable (the borrowed value for a borrow), or a named
    /// function used as a value.
    fn lookup(&self, name: &str) -> Value {
        match self.find_slot(name) {
            Some(slot) => {
                let (s, path) = follow(slot);
                let v = at(&s.borrow(), &path).clone();
                v
            }
            None => Value::Func(FnRef::Named(name.to_string())),
        }
    }

    fn field_index(&self, value: &Value, field: &str) -> usize {
        if let Value::Tuple(_) = value {
            return field.parse().expect("checker guarantees a tuple index");
        }
        let Value::Struct(name, _) = value else {
            unreachable!("checker guarantees a struct")
        };
        self.struct_fields[&**name]
            .iter()
            .position(|f| *f == field)
            .expect("checker guarantees the field exists")
    }

    /// Follows a `.field` step from a location.
    fn step(&self, (s, mut path): (Slot, Vec<usize>), field: &Spanned<String>) -> RResult<(Slot, Vec<usize>)> {
        if matches!(at(&s.borrow(), &path), Value::Void) {
            return Err(no_value(&field.1));
        }
        let index = self.field_index(at(&s.borrow(), &path), &field.0);
        self.union_place(at_mut(&mut s.borrow_mut(), &path), index);
        path.push(index);
        // A field that keeps a borrow (`&'a mut Player p;`): the borrowed data.
        let kept = match at(&s.borrow(), &path) {
            Value::Ref(s2, p2) => Some((s2.clone(), p2.clone())),
            _ => None,
        };
        Ok(kept.unwrap_or((s, path)))
    }

    /// An empty value of this shape.
    fn empty(&self, shape: &EmptyShape) -> Value {
        match shape {
            EmptyShape::Empty => Value::Void,
            EmptyShape::Struct(name, fields, kept) => {
                let mut values: Vec<Value> = fields.iter().map(|f| self.empty(f)).collect();
                values.extend(kept.iter().map(|a| Value::Int(self.const_value(a), Type::I32)));
                Value::Struct(Rc::from(name.as_str()), values)
            }
            EmptyShape::Tuple(items) => Value::Tuple(items.iter().map(|i| self.empty(i)).collect()),
            EmptyShape::Array(n, elem) if self.knows_arg(n) => Value::Array(vec![self.empty(elem); self.const_value(n) as usize]),
            EmptyShape::Array(..) => Value::Void,
        }
    }

    /// The number in another field of the union, read as field `index`, when both
    /// are numbers of the same size; also where it was.
    fn union_bits(&self, name: &str, fields: &[Value], index: usize, span: &Span) -> Option<(usize, RResult<Value>)> {
        let types = self.info.unions.get(name)?;
        let shown = types[index].1?;
        let from = (0..types.len()).find(|&j| j != index && !matches!(fields[j], Value::Void))?;
        let real = types[from].1.filter(|r| r.byte_size() == shown.byte_size())?;
        Some((from, reinterpret(&fields[from], real, shown, span)))
    }

    /// The place of field `index` of a union is used: what the union holds is
    /// from now on kept in that field.
    fn union_place(&self, v: &mut Value, index: usize) {
        let Value::Struct(name, fields) = v else { return };
        let Some(types) = self.info.unions.get(&**name) else { return };
        if !matches!(fields[index], Value::Void) {
            return;
        }
        if let Some((from, Ok(v))) = self.union_bits(name, fields, index, &(0..0)) {
            fields[from] = Value::Void;
            fields[index] = v;
        } else {
            fields[index] = self.empty(&types[index].0);
        }
    }

    /// Something is written at `path`: the other fields of every union on the way
    /// no longer hold a value.
    fn union_written(&self, s: &Slot, path: &[usize]) {
        if self.info.unions.is_empty() {
            return;
        }
        let mut data = s.borrow_mut();
        let mut v = &mut *data;
        for &i in path {
            if let Value::Struct(name, fields) = &mut *v {
                if let Some(types) = self.info.unions.get(&**name) {
                    for (j, f) in fields.iter_mut().enumerate().take(types.len()) {
                        if j != i {
                            *f = Value::Void;
                        }
                    }
                }
            }
            v = at_mut(v, &[i]);
        }
    }

    /// Whether `path` goes through a union.
    fn in_union(&self, s: &Slot, path: &[usize]) -> bool {
        let data = s.borrow();
        !self.info.unions.is_empty() && (0..path.len()).any(|n| matches!(at(&data, &path[..n]), Value::Struct(name, _) if self.info.unions.contains_key(&**name)))
    }

    /// Reads field `index` of a union.
    fn union_read(&self, name: &str, fields: &[Value], index: usize, span: &Span) -> RResult<Value> {
        if !has_empty(&fields[index]) {
            return Ok(fields[index].clone());
        }
        if let Some((_, v)) = self.union_bits(name, fields, index, span) {
            return v;
        }
        if (0..self.info.unions[name].len()).any(|j| j != index && !has_empty(&fields[j]) && !matches!(&fields[j], Value::Struct(_, f) if f.is_empty())) {
            let mut d = runtime_error(span, "another field of this union was written last");
            d.label("the interpreter has no real memory, so it cannot read these bytes as another type");
            d.help("this works only in a compiled program (`flint build`); in the interpreter only numbers of the same size can be read as each other");
            return Err(d);
        }
        Err(no_value(span))
    }

    /// Location of a place (`x`, `p.x`, `a[i]`); through a borrow it is the borrowed data.
    fn place_ref(&mut self, place: &Place) -> RResult<(Slot, Vec<usize>)> {
        self.has_value(&place.root.0)?;
        let mut loc = follow(self.slot_of(&place.root.0));
        for seg in &place.path {
            loc = match seg {
                Seg::Field(f) => self.step_field(loc, f)?,
                Seg::Index(i, _) if self.info.index_calls.contains_key(&(i.1.start, i.1.end)) => self.call_indexer(Value::Ref(loc.0, loc.1), i)?,
                Seg::Index(i, span) => {
                    let w = self.window(loc, span)?;
                    self.elem_loc(w, i)?
                }
            };
        }
        Ok(loc)
    }

    /// Location of a place written as an expression.
    fn expr_ref(&mut self, (e, span): &Spanned<Expr>) -> RResult<(Slot, Vec<usize>)> {
        Ok(match e {
            Expr::Var(name) => {
                self.has_value(name)?;
                follow(self.slot_of(name))
            }
            Expr::Field { base, field } => {
                let loc = self.expr_ref(base)?;
                self.step_field(loc, field)?
            }
            Expr::Index { base, index } if self.info.index_calls.contains_key(&(index.1.start, index.1.end)) => {
                // `cfg["port"]`: what the indexer gives.
                let this = if matches!(base.0, Expr::Var(_) | Expr::Field { .. } | Expr::Index { .. } | Expr::Deref(_)) {
                    let (s, path) = self.expr_ref(base)?;
                    Value::Ref(s, path)
                } else {
                    let v = self.eval(base)?;
                    if is_fresh(&base.0) { self.lend_temp(v) } else { v }
                };
                self.call_indexer(this, index)?
            }
            Expr::Index { base, index } => {
                let w = self.view(base)?;
                self.elem_loc(w, index)?
            }
            Expr::Deref(p) if self.info.derefs.contains_key(&(span.start, span.end)) => {
                // `*b` on a wrapper with `Deref`.
                let base = if matches!(p.0, Expr::Var(_) | Expr::Field { .. } | Expr::Index { .. } | Expr::Deref(_)) {
                    let (s, path) = self.expr_ref(p)?;
                    Value::Ref(s, path)
                } else {
                    let v = self.eval(p)?;
                    if is_fresh(&p.0) { self.lend_temp(v) } else { v }
                };
                match self.open_derefs(span, base)? {
                    Value::Ref(s, path) => (s, path),
                    v => (slot(v), Vec::new()),
                }
            }
            Expr::Deref(p) => {
                let v = self.eval(p)?;
                self.ptr_target(v, span)?
            }
            // A field of what a call gives (`best(a, b).name`, `l.get(1).unwrap().name`):
            // a borrow it gives is followed, a new value lives for the statement.
            Expr::Call(..) | Expr::MethodCall { .. } | Expr::Unary(..) | Expr::Binary(..) => {
                let v = self.eval(&(e.clone(), span.clone()))?;
                match v {
                    Value::Ref(s, path) => (s, path),
                    v => {
                        let v = if is_fresh(e) { self.lend_temp(v) } else { v };
                        match v {
                            Value::Ref(s, path) => (s, path),
                            v => (slot(v), Vec::new()),
                        }
                    }
                }
            }
            _ => unreachable!("checker guarantees a place"),
        })
    }

    /// The elements an array or slice expression stands for, without copying them.
    fn view(&mut self, e: &Spanned<Expr>) -> RResult<Window> {
        if self.info.iter_calls.contains(&(e.1.start, e.1.end)) {
            // `foreach` over a value with `impl Iterable`: through what `iter()` gives.
            let this = if matches!(e.0, Expr::Var(_) | Expr::Field { .. } | Expr::Index { .. } | Expr::Deref(_)) {
                let (s, path) = self.expr_ref(e)?;
                Value::Ref(s, path)
            } else {
                let v = self.eval(e)?;
                if is_fresh(&e.0) { self.lend_temp(v) } else { v }
            };
            let v = self.call_view_method(this, "iter", &e.1)?;
            return self.value_window(v, &e.1);
        }
        if matches!(e.0, Expr::Var(_) | Expr::Field { .. } | Expr::Index { .. } | Expr::Deref(_)) {
            let loc = self.expr_ref(e)?;
            return self.window(loc, &e.1);
        }
        let v = self.eval(e)?;
        // A new value (e.g. a list made by a call) lives until the end of the statement.
        let v = if is_fresh(&e.0) { self.lend_temp(v) } else { v };
        self.value_window(v, &e.1)
    }

    /// The elements of a value used like an array (a temporary one gets its own slot).
    fn value_window(&mut self, v: Value, span: &Span) -> RResult<Window> {
        Ok(match v {
            Value::Ref(s, path) => self.window((s, path), span)?,
            Value::Slice(s, path, start, len) => (s, path, start, len),
            v @ (Value::Array(_) | Value::Struct(..)) => self.window((slot(v), Vec::new()), span)?,
            _ => unreachable!("checker guarantees an array"),
        })
    }

    /// The elements at a location: an array, a slice, or a struct with
    /// `impl Sliceable` (the elements of its `slice()`).
    fn window(&mut self, (s, path): (Slot, Vec<usize>), span: &Span) -> RResult<Window> {
        let is_struct = matches!(at(&s.borrow(), &path), Value::Struct(..));
        if !is_struct {
            return Ok(window((s, path)));
        }
        let name = match at(&s.borrow(), &path) {
            Value::Struct(name, _) => name.clone(),
            _ => unreachable!(),
        };
        let has = |m: &str| self.funcs.contains_key(format!("{name}::{m}").as_str());
        // `slice()` of `impl Sliceable`; otherwise the value inside a wrapper
        // with `impl Deref` (`TABLE[3]` on a `LazyLock<i32[256]>`).
        let method = if has("slice") {
            "slice"
        } else if has("derefMut") {
            "derefMut"
        } else {
            "deref"
        };
        let v = self.call_view_method(Value::Ref(s, path), method, span)?;
        self.value_window(v, span)
    }

    /// `x[key]` with `impl Index<K>` / `IndexMut<K>`: calls the recorded
    /// `index` / `indexMut` with the key; the location of the element it gives.
    fn call_indexer(&mut self, this: Value, index: &Spanned<Expr>) -> RResult<(Slot, Vec<usize>)> {
        let method = self.info.index_calls[&(index.1.start, index.1.end)].clone();
        let mut this = this;
        if let Some(steps) = self.info.index_derefs.get(&(index.1.start, index.1.end)).cloned() {
            // `g["a"]`: the indexer of the value inside the wrapper.
            for m in steps {
                let t = match this {
                    Value::Ref(..) => this,
                    v => self.unowned(v),
                };
                this = self.call_view_method(t, if m { "derefMut" } else { "deref" }, &index.1)?;
            }
        }
        let key = self.eval(index)?;
        let key = if is_fresh(&index.0) { self.lend_temp(key) } else { key };
        let mut tuple_env = None;
        let name: Rc<str> = match deref(this.clone()) {
            Value::Struct(name, _) => name,
            Value::Enum(e, ..) => Rc::from(e.name.as_str()),
            v @ (Value::Tuple(_) | Value::Result(..)) => {
                let (owner, env) = self.tuple_impl(&v, &(method.clone(), index.1.clone()))?.expect("checker guarantees the impl");
                tuple_env = Some(env);
                owner
            }
            v => builtin_name(&v).expect("checker guarantees a struct, an enum, a tuple or a built-in type"),
        };
        let k = format!("{name}::{method}");
        let f = *self.funcs.get(k.as_str()).expect("checker guarantees the indexer");
        self.next_env = tuple_env.or_else(|| self.env_of_this(&k, &this));
        Ok(match self.call_func(f, Some(this), vec![key], &index.1)? {
            Value::Ref(s, path) => (s, path),
            v => (slot(v), Vec::new()),
        })
    }

    /// The type name of a built-in value whose `impl` has `method` (`impl Twice for i32`).
    fn impl_of_builtin(&self, v: &Value, method: &Spanned<String>) -> RResult<Option<Rc<str>>> {
        if let Value::Tuple(_) | Value::Result(..) = v {
            if let Some((owner, _)) = self.tuple_impl(v, method)? {
                return Ok(Some(owner));
            }
        }
        Ok(self.impl_of_builtin_type(v, method))
    }

    /// The name of a type by its number at run time.
    fn rt_name(&self, id: i128) -> String {
        let known = &self.info.rt_enums;
        match known.get(id as usize) {
            Some(n) => n.clone(),
            None => self.more_types.borrow().get((id as usize).wrapping_sub(known.len())).cloned().unwrap_or_default(),
        }
    }

    /// The number of a type at run time by its name.
    fn rt_number(&self, name: &str) -> i128 {
        if let Some(i) = self.info.rt_enums.iter().position(|n| n == name) {
            return i as i128;
        }
        let mut more = self.more_types.borrow_mut();
        let i = more.iter().position(|n| n == name).unwrap_or_else(|| {
            more.push(name.to_string());
            more.len() - 1
        });
        (self.info.rt_enums.len() + i) as i128
    }

    /// The tuple type whose impl has `method` for the tuple `v` (`(A, u16)`), and the
    /// values of its parameters. The checker says it for a known type; in generic code
    /// the type of `T` does, or else the values in the tuple.
    fn tuple_impl(&self, v: &Value, method: &Spanned<String>) -> RResult<Option<(Rc<str>, HashMap<String, i128>)>> {
        let key = (method.1.start, method.1.end);
        let has = |o: &str| {
            let k = format!("{o}::{}", method.0);
            self.funcs.contains_key(k.as_str()) || self.funcs.keys().any(|f| f.strip_prefix(k.as_str()).is_some_and(|r| r.starts_with('[')))
        };
        if let Some(t) = self.info.recv_params.get(&key).and_then(|p| self.genv.last()?.get(p)) {
            if let Some((owner, mut env)) = self.tuple_impl_of(&self.rt_name(*t), has) {
                env.insert("Self".to_string(), *t);
                return Ok(Some((owner, env)));
            }
        }
        let known = self.info.slice_methods.get(&key);
        let mut found = Vec::new();
        for (owner, shape) in &self.info.tuple_owners {
            if known.is_some_and(|k| k != owner) || !has(owner) || found.iter().any(|(o, _): &(Rc<str>, _)| **o == **owner) {
                continue;
            }
            let mut env = HashMap::default();
            if self.value_fits(v, shape, &mut env) {
                found.push((Rc::from(owner.as_str()), env));
            }
        }
        if found.len() > 1 {
            let list: Vec<String> = found.iter().map(|(o, _)| format!("`{o}`")).collect();
            return Err(runtime_error(&method.1, format!("the interpreter cannot tell which impl has `{}` for this tuple: {}; the native compiler can (`flint run`)", method.0, list.join(" or "))));
        }
        Ok(found.pop())
    }

    /// The impl that fits the tuple type with this name, among those for which `has` holds,
    /// and the values of its parameters.
    fn tuple_impl_of(&self, name: &str, has: impl Fn(&str) -> bool) -> Option<(Rc<str>, HashMap<String, i128>)> {
        self.info.tuple_owners.iter().filter(|(o, _)| has(o)).find_map(|(owner, shape)| {
            let mut env = HashMap::default();
            self.name_fits(name, shape, &mut env).then(|| (Rc::from(owner.as_str()), env))
        })
    }

    /// Whether the type with this name is of the type of an impl; the values of its
    /// parameters go to `env`.
    fn name_fits(&self, name: &str, shape: &Shape, env: &mut HashMap<String, i128>) -> bool {
        let name = name.trim();
        let number = |text: &str, n: &Result<usize, String>, env: &mut HashMap<String, i128>| match (text.parse::<i128>(), n) {
            (Ok(v), Ok(n)) => v == *n as i128,
            (Ok(v), Err(p)) => *env.entry(p.clone()).or_insert(v) == v,
            _ => false,
        };
        let all = |names: Vec<String>, shapes: &[Shape], env: &mut HashMap<String, i128>| names.len() == shapes.len() && names.iter().zip(shapes).all(|(n, s)| self.name_fits(n, s, env));
        match shape {
            Shape::Param(p) => {
                let id = self.rt_number(name);
                *env.entry(p.clone()).or_insert(id) == id
            }
            Shape::Tuple(shapes) => name.strip_prefix('(').and_then(|n| n.strip_suffix(')')).is_some_and(|n| all(split_top(n), shapes, env)),
            Shape::Array(elem, len) => {
                name.strip_suffix(']').and_then(|n| n.rsplit_once('[')).is_some_and(|(e, n)| number(n, len, env) && self.name_fits(e, elem, env))
            }
            Shape::Named(n, args) if args.is_empty() => name == n,
            Shape::Named(n, args) => name.strip_prefix(n.as_str()).and_then(|r| r.strip_prefix('<')).and_then(|r| r.strip_suffix('>')).is_some_and(|r| all(split_top(r), args, env)),
            Shape::Len(n) => number(name, n, env),
            Shape::Address(n) => name == n,
        }
    }

    /// Whether a value can be of the type of an impl; the values of its parameters
    /// go to `env`. A value knows the name of its struct, not its type arguments.
    fn value_fits(&self, v: &Value, shape: &Shape, env: &mut HashMap<String, i128>) -> bool {
        let v = deref(v.clone());
        match (shape, &v) {
            (Shape::Param(n), v) => {
                let Some(name) = self.value_type(v) else { return true };
                let id = self.rt_number(&name);
                *env.entry(n.clone()).or_insert(id) == id
            }
            (Shape::Tuple(shapes), Value::Tuple(items)) => shapes.len() == items.len() && items.iter().zip(shapes).all(|(v, s)| self.value_fits(v, s, env)),
            (Shape::Array(elem, len), Value::Array(items)) => {
                let n = items.len();
                let len_ok = match len {
                    Ok(len) => *len == n,
                    Err(name) => *env.entry(name.clone()).or_insert(n as i128) == n as i128,
                };
                len_ok && items.first().is_none_or(|i| self.value_fits(i, elem, env))
            }
            (Shape::Address(_), Value::Ptr(_) | Value::Func(_)) => true,
            (Shape::Named(n, args), Value::Result(ok, v)) => n == "Result" && self.value_fits(v, &args[!*ok as usize], env),
            (Shape::Named(n, _), v) => self.value_type(v).is_some_and(|t| t == *n),
            _ => false,
        }
    }

    /// The name of the type of a value, as far as the value knows it.
    fn value_type(&self, v: &Value) -> Option<String> {
        Some(match v {
            Value::Struct(n, _) => n.to_string(),
            Value::Enum(e, ..) => e.name.clone(),
            Value::Tuple(items) => format!("({})", items.iter().map(|i| self.value_type(&deref(i.clone()))).collect::<Option<Vec<_>>>()?.join(", ")),
            Value::Array(items) => format!("{}[{}]", self.value_type(&deref(items.first()?.clone()))?, items.len()),
            v => return builtin_name(v).map(|n| n.to_string()),
        })
    }

    /// Whether the type of the value has the trait, as far as the value tells.
    fn value_has_trait(&self, v: &Value, tr: &str) -> bool {
        let v = &deref(v.clone());
        let by_impl = |n: &str| self.program.impls.iter().any(|i| i.target.0 == n && i.trait_name.as_ref().is_some_and(|t| t.0 == tr));
        let parts = |items: &[Value]| items.iter().all(|x| self.value_has_trait(x, tr));
        let structural = matches!(tr, "std::core::Printable" | "std::core::Equatable");
        match v {
            Value::Struct(n, _) => by_impl(n),
            Value::Enum(e, _, items) => by_impl(&e.name) || structural && parts(items),
            Value::Result(_, x) => parts(std::slice::from_ref(x)),
            Value::Tuple(items) | Value::Array(items) => parts(items),
            Value::Slice(..) => slice_elems(v).is_none_or(|items| parts(&items)),
            Value::Void => false,
            v => {
                let Some(n) = self.value_type(v) else { return tr == "std::core::Printable" };
                self.sizes.get_or_init(|| crate::native::TypeSizes::new(self.program, self.info)).has_trait(&n, tr)
            }
        }
    }

    fn impl_of_builtin_type(&self, v: &Value, method: &Spanned<String>) -> Option<Rc<str>> {
        // (`T : Equatable` with a built-in type: its own `==`)
        if self.plain_method(&method.0, &method.1) == Some(true) && !matches!(v, Value::Struct(..)) {
            let own = builtin_name(v).is_some_and(|n| self.funcs.contains_key(format!("{n}::{}", method.0).as_str()));
            if !own {
                return None;
            }
        }
        let has = |n: &str| {
            let k = format!("{n}::{}", method.0);
            // A method of a generic trait is named with its arguments (`asRef[u8[]]`).
            self.funcs.contains_key(k.as_str()) || self.funcs.keys().any(|f| f.starts_with(k.as_str()) && f[k.len()..].starts_with('['))
        };
        if let Some(n) = self.info.slice_methods.get(&(method.1.start, method.1.end)) {
            if has(n) {
                return Some(Rc::from(n.as_str()));
            }
        }
        if let Some(name) = builtin_name(v) {
            return has(&name).then_some(name);
        }
        // An array in generic code with `impl<T, usize N> Trait for T[N]`.
        if matches!(v, Value::Array(_)) {
            let found = self.funcs.keys().find_map(|k| {
                let (owner, m) = k.rsplit_once("::")?;
                let inner = owner.strip_suffix(']')?.rsplit_once('[')?.1;
                (!inner.is_empty() && (m == method.0 || m.starts_with(&format!("{}[", method.0)))).then_some(owner)
            });
            if let Some(o) = found {
                return Some(Rc::from(o));
            }
        }
        // A slice in generic code (`impl AsBytes for u8[]`): the type of its elements.
        let first = match v {
            Value::Array(items) => items.first().cloned(),
            Value::Slice(s, path, start, len) if *len > 0 => match at(&s.borrow(), path) {
                Value::Array(items) => items.get(*start).cloned(),
                _ => None,
            },
            Value::Slice(..) => None,
            _ => return None,
        };
        if let Some(e) = first.map(deref) {
            let en = match &e {
                Value::Struct(n, _) => Some(n.clone()),
                Value::Enum(en, ..) => Some(Rc::from(en.name.as_str())),
                e => builtin_name(e),
            };
            if let Some(en) = en {
                let n = format!("{en}[]");
                if has(&n) {
                    return Some(Rc::from(n.as_str()));
                }
            }
        }
        // `impl<T> X for T[]`: for every slice.
        if let Some(o) = self.info.slice_owners.iter().find(|o| has(o)) {
            return Some(Rc::from(o.as_str()));
        }
        // An empty slice: the one slice type with this method.
        let mut found = self.funcs.keys().filter_map(|k| {
            let (owner, m) = k.rsplit_once("::")?;
            (owner.ends_with("[]") && (m == method.0 || m.starts_with(&format!("{}[", method.0)))).then_some(owner)
        });
        let one = found.next()?;
        if found.any(|o| o != one) {
            return None;
        }
        Some(Rc::from(one))
    }

    /// Calls `slice()` / `iter()` of a struct (or enum) value given as `this`.
    fn call_view_method(&mut self, this: Value, method: &str, span: &Span) -> RResult<Value> {
        let name: Rc<str> = match deref(this.clone()) {
            Value::Struct(name, _) => name,
            Value::Enum(e, ..) => Rc::from(e.name.as_str()),
            _ => unreachable!("checker guarantees a struct"),
        };
        let key = format!("{name}::{method}");
        let f = *self.funcs.get(key.as_str()).expect("checker guarantees the method");
        self.next_env = self.env_of_this(&key, &this);
        self.call_func(f, Some(this), Vec::new(), span)
    }

    /// Evaluates an index (with `$` set) and checks it against the window.
    fn elem_loc(&mut self, (s, mut path, start, len): Window, index: &Spanned<Expr>) -> RResult<(Slot, Vec<usize>)> {
        self.dollars.push(len as i128 - 1);
        let i = self.eval(index);
        self.dollars.pop();
        let i = index_value(deref(i?));
        if i < 0 || i >= len as i128 {
            return Err(out_of_bounds(&index.1, format!("index {i}"), len));
        }
        path.push(start + i as usize);
        Ok((s, path))
    }

    /// `Some(this[i])` in a function that lends its result: a value that is
    /// copied (a number, a `copy struct`) is given as a copy; with `mut` it is
    /// always the place.
    fn lent_as_copy(&self, e: &Spanned<Expr>, v: &Value) -> bool {
        if matches!(e.0, Expr::MutRef(_) | Expr::MutOf(_)) {
            return false;
        }
        let Value::Ref(s, path) = v else { return false };
        match at(&s.borrow(), path) {
            Value::Int(..) | Value::UInt(..) | Value::Float(..) | Value::Bool(_) | Value::Char(_) | Value::Str(_) => true,
            Value::Struct(name, _) => self.copy_structs.contains(&**name),
            Value::Enum(_, _, data) => data.is_empty(),
            _ => false,
        }
    }

    fn is_borrow_site(&self, span: &Span) -> bool {
        // (also used for `foreach` variables)
        self.info.borrows.contains(&(span.start, span.end))
    }

    /// A condition of `if` and loops: the new values it made end with it.
    fn eval_cond(&mut self, e: &Spanned<Expr>) -> RResult<bool> {
        let mark = self.temps.len();
        let v = self.eval_bool(e)?;
        self.drop_temps(mark)?;
        Ok(v)
    }

    fn eval_bool(&mut self, e: &Spanned<Expr>) -> RResult<bool> {
        match self.eval(e)? {
            Value::Bool(b) => Ok(b),
            _ => unreachable!("checker guarantees a bool"),
        }
    }

    /// A borrow `&T` as the interpreter keeps it: a pointer. In generic code a
    /// struct comes lent without a type of its own (`f(mut player)`).
    fn as_ptr(&self, v: Value, name: &str) -> Value {
        let Value::Ref(s, path) = v else { return v };
        let inside = at(&s.borrow(), &path).clone();
        match inside {
            Value::Ptr(_) | Value::Slice(..) => inside,
            _ => self.ptr_to((s, path), name.into()),
        }
    }

    /// The other way: a pointer from generic code (`Option<&mut T>`) used as a
    /// lent struct.
    fn as_ref(&self, v: Value, span: &Span) -> RResult<Value> {
        match v {
            Value::Ptr(_) => {
                let (s, path) = self.ptr_target(v, span)?;
                Ok(Value::Ref(s, path))
            }
            v => Ok(v),
        }
    }

    fn eval(&mut self, e: &Spanned<Expr>) -> RResult<Value> {
        let key = (e.1.start, e.1.end);
        if self.info.amp_uses.contains(&key) {
            let name = expr_text(&e.0).unwrap_or_else(|| "the value".to_string());
            if matches!(e.0, Expr::Var(_) | Expr::Field { .. } | Expr::Index { .. }) && !self.info.moves.contains(&key) {
                let (s, path) = self.expr_ref(e)?;
                return Ok(self.as_ptr(Value::Ref(s, path), &name));
            }
            let v = self.eval_inner(e)?;
            return Ok(self.as_ptr(v, &name));
        }
        let v = self.eval_inner(e)?;
        if self.info.ref_rets.contains(&key) || (matches!(v, Value::Ptr(_)) && matches!(e.0, Expr::MethodCall { .. } | Expr::Try(_)) && self.info.kept_borrows.contains(&key)) {
            return self.as_ref(v, &e.1);
        }
        Ok(v)
    }

    fn eval_inner(&mut self, e: &Spanned<Expr>) -> RResult<Value> {
        let (expr, span) = e;
        match expr {
            Expr::Spread(_) => unreachable!("a pack is given on only in a call"),
            Expr::HasTrait(w) => {
                let name = &w.param.0;
                let unknown = || runtime_error(span, format!("{NO_TYPE} `{name}` here; the native compiler does (`flint run`)"));
                if let Some(types) = self.known.last() {
                    let t = types.get(name).ok_or_else(unknown)?;
                    let lacks = t.lacks(w);
                    let answer = lacks.is_none();
                    self.lacks = lacks.map(|tr| (t.clone(), tr));
                    return Ok(Value::Bool(answer));
                }
                let Some(id) = self.genv.last().and_then(|e| known_param(e, name)) else {
                    // The value says it, but for the type arguments of its struct.
                    let v = self.pack_item.as_ref().filter(|(t, _)| t == name).ok_or_else(unknown)?.1.clone();
                    return Ok(Value::Bool(w.traits.iter().all(|tr| self.value_has_trait(&v, &tr.0))));
                };
                let t = self.rt_name(id);
                if let Some(b) = self.has_traits.borrow().get(&(t.clone(), span.start)) {
                    return Ok(Value::Bool(*b));
                }
                let types = self.sizes.get_or_init(|| crate::native::TypeSizes::new(self.program, self.info));
                let b = w.traits.iter().all(|tr| types.has_trait(&t, &tr.0));
                self.has_traits.borrow_mut().insert((t, span.start), b);
                Ok(Value::Bool(b))
            }
            Expr::Int(text) => {
                let t = self.lit_type(span);
                let v = parse_int_literal(text).expect("checked literal");
                Ok(if t.is_signed_int() {
                    Value::Int(v as i128, t)
                } else {
                    Value::UInt(v, t)
                })
            }
            Expr::Float(text) => {
                let t = self.lit_type(span);
                Ok(Value::Float(round(parse_float_literal(text), t), t))
            }
            Expr::Bool(b) => Ok(Value::Bool(*b)),
            Expr::Char(c) => Ok(Value::Char(*c)),
            Expr::Str(s) => Ok(Value::Str(s.clone())),
            Expr::Bytes(b) => Ok(Value::Array(b.iter().map(|x| Value::UInt(*x as u128, Type::U8)).collect())),
            Expr::Var(_) if self.info.const_uses.contains_key(&(span.start, span.end)) => {
                let (name, t) = &self.info.const_uses[&(span.start, span.end)];
                let v = self.genv.last().and_then(|e| e.get(name)).copied().unwrap_or(0);
                Ok(if t.is_signed_int() { Value::Int(v, *t) } else { Value::UInt(v as u128, *t) })
            }
            Expr::Var(_) if self.is_borrow_site(span) => {
                let (s, path) = self.expr_ref(e)?;
                Ok(Value::Ref(s, path))
            }
            Expr::Var(name) if self.info.moves.contains(&(span.start, span.end)) => {
                // The value is given away: the variable is left empty, so it is
                // not cleaned up when it ends.
                let s = self.slot_of(name);
                let v = std::mem::replace(&mut *s.borrow_mut(), Value::Void);
                Ok(v)
            }
            Expr::Var(name) => {
                self.has_value(name)?;
                Ok(self.lookup(name))
            }
            // `own p.name` and `return p.name` take the field out; `p` no longer cleans it up.
            Expr::Field { .. } if self.info.moves.contains(&(span.start, span.end)) => {
                let (s, path) = self.expr_ref(e)?;
                let v = std::mem::replace(at_mut(&mut s.borrow_mut(), &path), Value::Void);
                if self.in_union(&s, &path) && has_empty(&v) {
                    return Err(no_value(span));
                }
                Ok(deref(v))
            }
            // A move of a variable empties it (see `Expr::Var` above).
            // `f(mut *b)`: the value inside the wrapper (or behind the pointer).
            Expr::MutOf(inner) if matches!(inner.0, Expr::Deref(_)) => {
                let (s, path) = self.expr_ref(inner)?;
                Ok(Value::Ref(s, path))
            }
            Expr::Own(inner) | Expr::MutOf(inner) => self.eval(inner),
            Expr::MutRef(place) => {
                let (s, path) = self.place_ref(place)?;
                self.union_written(&s, &path);
                Ok(Value::Ref(s, path))
            }
            Expr::Array(items) => {
                let mut values = Vec::with_capacity(items.len());
                for i in items {
                    match self.eval(i) {
                        Ok(v) => values.push(deref(v)),
                        Err(e) => return self.give_up(values, e),
                    }
                }
                Ok(Value::Array(values))
            }
            Expr::ArrayRepeat { value, counts } => {
                let mut v = deref(self.eval(value)?);
                for c in counts.iter().rev() {
                    let key = (c.1.start, c.1.end);
                    let n = match self.info.param_counts.get(&key) {
                        Some(name) => self.genv.last().and_then(|e| e.get(name)).copied().unwrap_or(0) as usize,
                        None => self.info.counts[&key],
                    };
                    v = Value::Array(vec![v; n]);
                }
                Ok(v)
            }
            Expr::Index { .. } if self.is_borrow_site(span) => {
                let (s, path) = self.expr_ref(e)?;
                Ok(Value::Ref(s, path))
            }
            Expr::Index { index, .. } if self.info.index_calls.contains_key(&(index.1.start, index.1.end)) => {
                let (s, path) = self.expr_ref(e)?;
                let v = at(&s.borrow(), &path).clone();
                Ok(v)
            }
            Expr::Index { base, index } => {
                let w = self.view(base)?;
                let (s, path) = self.elem_loc(w, index)?;
                let v = at(&s.borrow(), &path).clone();
                if matches!(v, Value::Void) {
                    return Err(no_value(span));
                }
                Ok(v)
            }
            Expr::Slice {
                base,
                lo,
                hi,
                inclusive,
                ..
            } => {
                if self.info.ptr_slices.contains(&(base.1.start, base.1.end)) {
                    return self.ptr_slice(base, lo, hi, *inclusive, span);
                }
                let (s, path, start, len) = self.view(base)?;
                self.dollars.push(len as i128 - 1);
                // `a..$` ends after the last element (also when there is none).
                let to_end = *inclusive && matches!(hi.0, Expr::Dollar);
                let l = self.eval(lo);
                let h = l.and_then(|l| Ok((l, if to_end { Value::Int(len as i128 - 1, Type::I64) } else { self.eval(hi)? })));
                self.dollars.pop();
                let (l, h) = h?;
                let (l, h) = (index_value(deref(l)), index_value(deref(h)));
                let end = if *inclusive { h + 1 } else { h };
                let op = if *inclusive { ".." } else { "..<" };
                if l < 0 || end > len as i128 {
                    return Err(out_of_bounds(span, format!("slice {l}{op}{h}"), len));
                }
                if l > end {
                    let mut d = runtime_error(span, format!("slice {l}{op}{h} starts after its end"));
                    d.label("the start must not be greater than the end");
                    return Err(d);
                }
                Ok(Value::Slice(s, path, start + l as usize, (end - l) as usize))
            }
            // The register of `out(reg) x` of `asm`.
            Expr::Undefined => Ok(Value::Void),
            Expr::Dollar => {
                let last = *self.dollars.last().expect("checker allows `$` only inside `[ ]`");
                let t = self.lit_type(span);
                if t.is_signed_int() {
                    Ok(Value::Int(last, t))
                } else if last < 0 {
                    let mut d = runtime_error(span, "the array is empty, so it has no last index `$`");
                    d.label("no elements");
                    Err(d)
                } else {
                    Ok(Value::UInt(last as u128, t))
                }
            }
            Expr::Legacy { .. } => unreachable!("the checker rejects the old syntax"),

            Expr::Unary(UnOp::Neg, inner) => {
                // `-128` must work for i8 even though `128` alone does not fit.
                if let Expr::Int(text) = &inner.0 {
                    let t = self.lit_type(&inner.1);
                    let v = parse_int_literal(text).expect("checked literal");
                    return Ok(Value::Int((v as i128).wrapping_neg(), t));
                }
                match deref(self.eval(inner)?) {
                    Value::Int(v, t) => signed(v.checked_neg(), t, span),
                    Value::Float(v, t) => Ok(Value::Float(-v, t)),
                    _ => unreachable!("checker guarantees a signed number"),
                }
            }
            Expr::Unary(UnOp::Not, inner) => Ok(match deref(self.eval(inner)?) {
                Value::Bool(b) => Value::Bool(!b),
                Value::Int(x, t) => Value::Int(!x, t),
                Value::UInt(x, t) => Value::UInt(!x & t.unsigned_max(), t),
                _ => unreachable!("checker guarantees a bool or an integer"),
            }),
            Expr::Unary(UnOp::Tilde, _) => unreachable!("checker rejects `~`"),
            Expr::Cast { ty, inner } => {
                let v = deref(self.eval(inner)?);
                if let Some(e) = self.enums.get(&ty.0).cloned() {
                    // A number becomes the variant with that number, or the default.
                    let n = match &v {
                        Value::Enum(..) => return Ok(v),
                        Value::Int(n, _) => Some(*n),
                        Value::UInt(n, _) => i128::try_from(*n).ok(),
                        _ => unreachable!("checker guarantees an integer"),
                    };
                    let i = n
                        .and_then(|n| e.variants.iter().position(|x| x.value == n))
                        .or(e.default)
                        .expect("checker guarantees a default or a known number");
                    return Ok(Value::Enum(e, i, Vec::new()));
                }
                let to = Type::from_name(&ty.0).expect("checker guarantees a type");
                // `(usize)p` – the address of a pointer.
                match v {
                    Value::Ptr(Ptr::Addr(a, _)) => Ok(cast(Value::UInt(a, Type::U64), to)),
                    Value::Ptr(Ptr::Var { name, .. }) => {
                        let mut d = runtime_error(span, format!("the interpreter has no real address of `{name}`"));
                        d.label("the interpreter has no real memory");
                        d.help("the address of a variable is known only in a compiled program (`flint build`); pointers made from numbers keep their number here");
                        Err(d)
                    }
                    v => Ok(cast(v, to)),
                }
            }

            Expr::Binary(l, BinOp::And, r) => {
                Ok(Value::Bool(self.eval_bool(l)? && self.eval_bool(r)?))
            }
            Expr::Binary(l, BinOp::Or, r) => {
                Ok(Value::Bool(self.eval_bool(l)? || self.eval_bool(r)?))
            }
            Expr::Binary(l, op, r) => {
                let a = self.eval(l)?;
                let a = if is_fresh(&l.0) { self.lend_temp(a) } else { a };
                let b = self.eval(r)?;
                let b = if is_fresh(&r.0) { self.lend_temp(b) } else { b };
                let (a, b) = (deref(a), deref(b));
                // Text: `+` makes a new `String`, `==` compares the text.
                if matches!(op, BinOp::Add | BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge) && (self.is_text_value(&a) || self.is_text_value(&b) || (*op == BinOp::Add && matches!(a, Value::Str(_)))) {
                    let (x, y) = (deref(self.as_text(a)?), deref(self.as_text(b)?));
                    if let (Value::Str(x), Value::Str(y)) = (&x, &y) {
                        return match op {
                            BinOp::Add => self.new_string(format!("{x}{y}"), span),
                            BinOp::Eq => Ok(Value::Bool(x == y)),
                            BinOp::Ne => Ok(Value::Bool(x != y)),
                            _ => Ok(Value::Bool(compare(*op, x.cmp(y)))),
                        };
                    }
                    return binop(x, *op, y, span);
                }
                // Structs compare through their traits (`Equatable`, `Comparable`).
                match op {
                    BinOp::Eq | BinOp::Ne if has_struct(&a) || matches!((&a, &b), (Value::Slice(..), _) | (_, Value::Slice(..))) => {
                        let eq = self.eq_values(&a, &b, span)?;
                        Ok(Value::Bool(eq == (*op == BinOp::Eq)))
                    }
                    BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge if matches!(a, Value::Struct(..) | Value::Tuple(_) | Value::Array(_) | Value::Slice(..)) || self.own_method(&a, "compare") => {
                        let c = self.order_values(&a, &b, span)?;
                        Ok(Value::Bool(compare(*op, c)))
                    }
                    BinOp::Add | BinOp::Sub if matches!((&a, &b), (Value::Ptr(_), Value::Int(..) | Value::UInt(..))) => {
                        let Value::Ptr(p) = a else { unreachable!() };
                        let n = index_value(b);
                        self.ptr_move(p, if *op == BinOp::Sub { -n } else { n }, span)
                    }
                    _ => binop(a, *op, b, span),
                }
            }

            Expr::Ternary(c, a, b) => {
                if self.eval_bool(c)? {
                    self.eval(a)
                } else {
                    self.eval(b)
                }
            }
            Expr::Match { value, arms } => self.eval_match(value, arms, span),
            Expr::Lambda(_) if self.info.closures.contains_key(&(span.start, span.end)) => self.closure_value(span),
            Expr::Lambda(_) => Ok(Value::Func(FnRef::Lambda(span.start, span.end))),
            Expr::Path { ty, name, .. } => Ok(Value::Func(FnRef::Named(format!("{}::{}", ty.0, name.0)))),
            Expr::GenericFn { name, .. } => Ok(Value::Func(FnRef::Named(name.0.clone()))),
            Expr::Variant { args: VariantArgs::Tuple(a, _), .. } if self.info.enum_statics.contains_key(&(span.start, span.end)) => {
                self.enum_static(a, span)
            }
            Expr::Variant { ty, variant, args, .. } => {
                let e = self.enums[&ty.0].clone();
                if variant.0 != "from" && !e.variants.iter().any(|v| v.name == variant.0) {
                    // `Shape::unit()` – a function of the enum, not a variant.
                    let f = Value::Func(FnRef::Named(format!("{}::{}", ty.0, variant.0)));
                    let VariantArgs::Tuple(a, _) = args else { return Ok(f) };
                    let v = self.call_value(f, None, a, span)?;
                    return Ok(if self.info.value_results.contains(&(span.start, span.end)) { deref(v) } else { v });
                }
                if variant.0 == "from" {
                    let VariantArgs::Tuple(a, _) = args else { unreachable!() };
                    let n = match deref(self.eval(&a[0])?) {
                        Value::Int(v, _) => Some(v),
                        Value::UInt(v, _) => i128::try_from(v).ok(),
                        _ => unreachable!("checker guarantees an integer"),
                    };
                    let found = n.and_then(|n| e.variants.iter().position(|v| v.value == n));
                    return Ok(match found {
                        Some(i) => Value::Result(true, Box::new(Value::Enum(e, i, Vec::new()))),
                        None => {
                            let msg = format!("the number is not a value of {}", e.name);
                            Value::Result(false, Box::new(Value::Str(msg)))
                        }
                    });
                }
                let i = e.variant(&variant.0);
                let data = match args {
                    VariantArgs::None => Vec::new(),
                    VariantArgs::Tuple(items, _) => {
                        let mut values = Vec::with_capacity(items.len());
                        for item in items {
                            let v = self.eval(item)?;
                            // `Some(this.items[i])` in a function that keeps the borrow in the `Option`.
                            let kept = matches!(v, Value::Ref(..)) && self.info.kept_borrows.contains(&(item.1.start, item.1.end));
                            values.push(if kept && !self.lent_as_copy(item, &v) { v } else { deref(v) });
                        }
                        values
                    }
                    VariantArgs::Named(fields) => {
                        let mut values: HashMap<&str, Value> = HashMap::default();
                        for (fname, v) in fields {
                            let x = self.eval(v)?;
                            // `Right { p = mut a }` with `&'a mut Player p`: the borrow itself.
                            let kept = matches!(x, Value::Ref(..)) && self.info.kept_borrows.contains(&(v.1.start, v.1.end));
                            values.insert(fname.0.as_str(), if kept { x } else { deref(x) });
                        }
                        let order = e.variants[i].fields.as_ref().expect("checker guarantees named fields");
                        order
                            .iter()
                            .map(|f| values.remove(f.as_str()).expect("checker guarantees all fields"))
                            .collect()
                    }
                };
                Ok(Value::Enum(e, i, data))
            }

            Expr::StructLit { name, fields, .. } => {
                let mut values: HashMap<&str, Value> = HashMap::default();
                for (fname, v) in fields {
                    match self.eval(v) {
                        Ok(v) => values.insert(fname.0.as_str(), v),
                        Err(e) => {
                            let made = fields.iter().filter_map(|(f, _)| values.remove(f.0.as_str())).collect();
                            return self.give_up(made, e);
                        }
                    };
                }
                let order = &self.struct_fields[name.0.as_str()];
                let mut ordered: Vec<Value> = order
                    .iter()
                    // (a union sets one field: the others are empty)
                    .map(|f| values.remove(f).unwrap_or(Value::Void))
                    .collect();
                // The types of `Enum` parameters are kept after the fields.
                if let Some(targs) = self.info.struct_targs.get(&(span.start, span.end)) {
                    for a in targs.clone() {
                        ordered.push(Value::Int(self.const_value(&a), Type::I32));
                    }
                }
                Ok(Value::Struct(Rc::from(name.0.as_str()), ordered))
            }
            Expr::Field { base, field } if self.info.builtins.contains(&(span.start, span.end)) => {
                // `a.len`
                let (_, _, _, len) = if self.info.derefs.contains_key(&(field.1.start, field.1.end)) {
                    // `b.len` on a wrapper of an array.
                    let base_v = if matches!(base.0, Expr::Var(_) | Expr::Field { .. } | Expr::Index { .. }) {
                        let (s, path) = self.expr_ref(base)?;
                        Value::Ref(s, path)
                    } else {
                        let v = self.eval(base)?;
                        if is_fresh(&base.0) { self.lend_temp(v) } else { v }
                    };
                    let v = self.open_derefs(&field.1, base_v)?;
                    self.value_window(v, &field.1)?
                } else {
                    self.view(base)?
                };
                Ok(Value::UInt(len as u128, Type::Usize))
            }
            Expr::Field { base, field } if field.0 == "len" && matches!(&base.0, Expr::Var(n) if self.is_pack(n)) => {
                let Expr::Var(n) = &base.0 else { unreachable!() };
                let Value::Tuple(items) = deref(self.read_var(n)) else { unreachable!("a pack is a tuple") };
                Ok(Value::UInt(items.len() as u128, Type::Usize))
            }
            Expr::Field { .. } if self.is_borrow_site(span) => {
                let (s, path) = self.expr_ref(e)?;
                if self.in_union(&s, &path) && has_empty(at(&s.borrow(), &path)) {
                    return Err(no_value(span));
                }
                Ok(Value::Ref(s, path))
            }
            Expr::Field { base, field } => {
                let v = if !self.info.derefs.contains_key(&(field.1.start, field.1.end)) {
                    let v = self.eval(base)?;
                    // `make().name`: the rest of the new value is cleaned up at the end of the statement.
                    if is_fresh(&base.0) { self.lend_temp(v) } else { v }
                } else if matches!(base.0, Expr::Var(_) | Expr::Field { .. } | Expr::Index { .. }) || is_deref_place(&base.0) {
                    let (s, path) = self.expr_ref(base)?;
                    self.open_derefs(&field.1, Value::Ref(s, path))?
                } else {
                    let v = self.eval(base)?;
                    let v = if is_fresh(&base.0) { self.lend_temp(v) } else { v };
                    self.open_derefs(&field.1, v)?
                };
                let v = deref(v);
                if matches!(v, Value::Void) {
                    return Err(no_value(span));
                }
                let index = self.field_index(&v, &field.0);
                match v {
                    Value::Struct(name, fields) if self.info.unions.contains_key(&*name) => self.union_read(&name, &fields, index, span),
                    Value::Struct(_, mut fields) | Value::Tuple(mut fields) => Ok(fields.swap_remove(index)),
                    _ => unreachable!("checker guarantees a struct"),
                }
            }

            Expr::MethodCall { recv, method, args, .. } => {
                let v = self.method_call(recv, method, args, span)?;
                // Generic code lends its result, but for this type it is a copy.
                Ok(if self.info.value_results.contains(&(span.start, span.end)) { deref(v) } else { v })
            }

            Expr::IncDec {
                place,
                increment,
                prefix,
            } => {
                let (s, path) = self.place_ref(place)?;
                let old = at(&s.borrow(), &path).clone();
                let new = match &old {
                    Value::Int(v, t) => {
                        let r = if *increment { v.checked_add(1) } else { v.checked_sub(1) };
                        signed(r, *t, span)?
                    }
                    Value::UInt(v, t) => {
                        let r = if *increment { v.checked_add(1) } else { v.checked_sub(1) };
                        unsigned(r, *t, span)?
                    }
                    Value::Ptr(p) => self.ptr_move(p.clone(), if *increment { 1 } else { -1 }, span)?,
                    _ => unreachable!("checker guarantees an integer"),
                };
                *at_mut(&mut s.borrow_mut(), &path) = new.clone();
                Ok(if *prefix { new } else { old })
            }

            Expr::DerefIncDec {
                target,
                increment,
                prefix,
            } => {
                let (s, path) = self.expr_ref(target)?;
                let old = at(&s.borrow(), &path).clone();
                let new = match &old {
                    Value::Int(v, t) => {
                        let r = if *increment { v.checked_add(1) } else { v.checked_sub(1) };
                        signed(r, *t, span)?
                    }
                    Value::UInt(v, t) => {
                        let r = if *increment { v.checked_add(1) } else { v.checked_sub(1) };
                        unsigned(r, *t, span)?
                    }
                    _ => unreachable!("checker guarantees an integer"),
                };
                *at_mut(&mut s.borrow_mut(), &path) = new.clone();
                Ok(if *prefix { new } else { old })
            }
            Expr::Deref(p) if !self.is_borrow_site(span) && !self.info.derefs.contains_key(&(span.start, span.end)) => {
                // Reading a number through a pointer cast to another number type of the
                // same size (`*(*const char)&n`): the same bits as the other type, as in a
                // compiled program.
                let mut pv = deref(self.eval(p)?);
                let mut view = None;
                if let Value::Ptr(Ptr::Var { view: v, .. }) = &mut pv {
                    if v.is_some_and(|(real, shown)| scalar_bits_type(real) && scalar_bits_type(shown) && real.byte_size() == shown.byte_size()) {
                        view = v.take();
                    }
                }
                let (s, path) = self.ptr_target(pv, span)?;
                let v = at(&s.borrow(), &path).clone();
                match view {
                    Some((real, shown)) => reinterpret(&v, real, shown, span),
                    None => Ok(v),
                }
            }
            Expr::Deref(_) => {
                let (s, path) = self.expr_ref(e)?;
                if self.is_borrow_site(span) {
                    return Ok(Value::Ref(s, path));
                }
                let v = at(&s.borrow(), &path).clone();
                Ok(v)
            }
            // `&s`, `&a[0..2]` as a `&T[]`: the slice itself.
            Expr::AddrOf { inner, .. } if self.info.slice_refs.contains(&(span.start, span.end)) => {
                let (s, path, start, len) = self.view(inner)?;
                Ok(Value::Slice(s, path, start, len))
            }
            Expr::AddrOf { mutable, inner, .. } => {
                if is_deref_place(&inner.0) {
                    let loc = self.expr_ref(inner)?;
                    if *mutable {
                        self.union_written(&loc.0, &loc.1);
                    }
                    let name = deref_root(&inner.0)
                        .and_then(|p| expr_text(&p.0))
                        .map(|n| format!("*{n}"))
                        .unwrap_or("the pointed value".to_string());
                    return Ok(self.ptr_to(loc, name.into()));
                }
                // (`&mut MAX`: a copy of the `const`)
                let known = expr_to_place(inner).filter(|_| !self.info.const_copies.contains(&(inner.1.start, inner.1.end)));
                let stored = known.as_ref().is_some_and(|p| self.find_slot(&p.root.0).is_some());
                let Some(place) = known.filter(|_| stored) else {
                    // `&5`, `&count()`, `&MAX`: the value lives to the end of the statement.
                    let loc = match self.eval(inner)? {
                        Value::Ref(s, path) => (s, path),
                        v => {
                            let s = slot(v);
                            self.temps.push(s.clone());
                            (s, Vec::new())
                        }
                    };
                    return Ok(self.ptr_to(loc, "a new value".into()));
                };
                let loc = self.place_ref(&place)?;
                if *mutable {
                    self.union_written(&loc.0, &loc.1);
                }
                Ok(self.ptr_to(loc, place.root.0.as_str().into()))
            }
            Expr::PtrCast { inner, .. } => {
                let size = self.info.ptr_sizes.get(&(span.start, span.end)).copied().unwrap_or(0);
                let addr = match deref(self.eval(inner)?) {
                    Value::Int(i, _) => (i as i64) as u64 as u128,
                    Value::UInt(u, _) => u & u64::MAX as u128,
                    // `(*const u8)p` – another pointer type.
                    Value::Ptr(Ptr::Addr(a, _)) => a,
                    // `(*mut T)p` with `p` a pointer to an array: to its first element.
                    Value::Ptr(Ptr::Var { slot, mut path, index, off: 0, name, view: None }) if self.info.ptr_elems.contains_key(&(span.start, span.end)) => {
                        path.extend(index.map(|i| i as usize));
                        if let Some(s) = slot.upgrade() {
                            let n = self.const_value(&self.info.ptr_elems[&(span.start, span.end)]);
                            let mut data = s.borrow_mut();
                            let v = at_mut(&mut data, &path);
                            if matches!(v, Value::Void) {
                                *v = Value::Array(vec![Value::Void; n as usize]);
                            }
                        }
                        return Ok(Value::Ptr(Ptr::Var { slot, path, index: Some(0), off: 0, name, view: None }));
                    }
                    Value::Ptr(Ptr::Var { slot, path, index, off, name, view }) => {
                        let view = match (self.info.ptr_retypes.get(&(span.start, span.end)), view) {
                            (None, v) => v,
                            (Some(&(_, to)), Some((real, _))) => (real != to).then_some((real, to)),
                            (Some(&(from, to)), None) => Some((from, to)),
                        };
                        return Ok(Value::Ptr(Ptr::Var { slot, path, index, off, name, view }));
                    }
                    _ => unreachable!("checker guarantees an integer or a pointer"),
                };
                Ok(Value::Ptr(Ptr::Addr(addr, size)))
            }

            Expr::Tuple(items) => {
                let mut values = Vec::with_capacity(items.len());
                for i in items {
                    match self.eval(i) {
                        Ok(v) => values.push(deref(v)),
                        Err(e) => return self.give_up(values, e),
                    }
                }
                Ok(Value::Tuple(values))
            }
            Expr::Try(inner) => match deref(self.eval(inner)?) {
                Value::Result(true, v) => Ok(*v),
                // `try` on an `Option`: `Some(v)` gives `v`, `None` is returned.
                Value::Enum(e, i, mut data) => {
                    if e.variants[i].name == "Some" {
                        Ok(data.swap_remove(0))
                    } else {
                        self.propagating = Some(Value::Enum(e, i, data));
                        Err(runtime_error(span, "`None` passed on by `try`"))
                    }
                }
                err @ Value::Result(false, _) => {
                    self.propagating = Some(err);
                    // Unwinds to `call_func`, which returns the error.
                    Err(runtime_error(span, "error passed on by `try`"))
                }
                _ => unreachable!("checker guarantees a Result"),
            },
            Expr::Call(callee, args) => {
                if let Expr::Var(name) = &callee.0 {
                    if name == "panic" && args.len() > 1 && self.find_slot(name).is_none() {
                        let text = self.format_args(args, span)?;
                        let mut d = runtime_error(span, format!("panic: {text}"));
                        d.label("the program stopped here");
                        return Err(d);
                    }
                    if name == "panic" && self.find_slot(name).is_none() {
                        let v = self.eval(&args[0])?;
                        let Value::Str(msg) = deref(self.as_text(v)?) else { unreachable!("checker guarantees a string") };
                        let mut d = runtime_error(span, format!("panic: {msg}"));
                        d.label("the program stopped here");
                        return Err(d);
                    }
                    if (name == "Ok" || name == "Err") && self.find_slot(name).is_none() {
                        let v = match args.first() {
                            Some(a) => deref(self.eval(a)?),
                            None => Value::Void,
                        };
                        return Ok(Value::Result(name == "Ok", Box::new(v)));
                    }
                }
                let direct = match &callee.0 {
                    Expr::Var(name) => self.find_slot(name).is_none(),
                    Expr::Path { .. } | Expr::GenericFn { .. } => true,
                    _ => false,
                };
                let key = (callee.1.start, callee.1.end);
                let place = !direct && (matches!(callee.0, Expr::Var(_) | Expr::Field { .. } | Expr::Index { .. }) || is_deref_place(&callee.0));
                let target = if place && !self.info.moves.contains(&key) {
                    let (s, path) = self.expr_ref(callee)?;
                    let v = at(&s.borrow(), &path).clone();
                    if closure_key(&v).is_some() { Value::Ref(s, path) } else { v }
                } else {
                    self.eval(callee)?
                };
                let named = match &target {
                    Value::Func(FnRef::Named(n)) if !direct => self.funcs.get(n.as_str()).copied().filter(|f| f.track_caller),
                    _ => None,
                };
                let taken = closure_key(&target).is_some() && self.info.moves.contains(&key);
                let v = if taken { self.call_taken(target, args, span) } else { self.call_value(target, None, args, span) };
                let v = v.map_err(|mut d| {
                    // A `#[trackCaller]` function called as a value reports itself (as in Rust).
                    if let Some(f) = named.filter(|_| d.span == *span) {
                        d.span = f.name.1.clone();
                    }
                    d
                })?;
                Ok(if self.info.value_results.contains(&(span.start, span.end)) { deref(v) } else { v })
            }
        }
    }

    /// Sleeps while `*p == expected`: here no other thread could change it.
    fn thread_wait(&mut self, args: Vec<Value>, span: &Span) -> RResult<Value> {
        let mut args = args.into_iter().map(deref);
        let mut arg = || args.next().expect("checker guarantees the arguments");
        let (p, expected, ms) = (arg(), heap::int(arg()), heap::int(arg()));
        let (s, path) = self.ptr_target(p, span)?;
        let now = heap::int(deref(at(&s.borrow(), &path).clone()));
        if now != expected {
            return Ok(Value::Bool(true));
        }
        if ms < 0 {
            let mut d = runtime_error(span, "the program would wait forever (a deadlock): no other thread can end this waiting");
            d.help("the interpreter runs only one thread; `flint run` without `--interp` (or `flint build`) makes a native program with threads");
            return Err(d);
        }
        std::thread::sleep(std::time::Duration::from_millis(ms as u64));
        Ok(Value::Bool(false))
    }

    /// How deep the running functions are, for `go_on` after a panic.
    fn state(&self) -> [usize; 4] {
        [self.scopes.len(), self.depth, self.genv.len(), self.packs.len()]
    }

    /// A panic was caught: the interpreter goes on from where `state` was taken.
    fn go_on(&mut self, [scopes, depth, envs, packs]: [usize; 4]) {
        debug_assert_eq!(scopes, self.scopes.len());
        self.depth = depth;
        self.genv.truncate(envs);
        self.packs.truncate(packs);
        self.pack_type.truncate(packs);
        self.next_env = None;
        self.next_captures.clear();
    }

    /// `std::panic::tryCall(f, data, message)`: calls `f(data)`; whether it panicked.
    fn try_call(&mut self, args: Vec<Value>, span: &Span) -> RResult<Value> {
        let mut args = args.into_iter();
        let mut arg = || args.next().expect("checker guarantees the arguments");
        let (Value::Func(target), data, message) = (deref(arg()), arg(), arg()) else { unreachable!("checker guarantees a function") };
        let f = self.func_of(&target);
        let state = self.state();
        let Err(e) = self.call_func(f, None, vec![data], span) else { return Ok(Value::Bool(false)) };
        if self.ended {
            return Err(e);
        }
        self.go_on(state);
        if let Some(report) = self.report {
            report(&e);
        }
        let text = self.new_string(e.msg.trim_start_matches("panic: ").to_string(), span)?;
        let Value::Ref(s, path) = message else { unreachable!("checker guarantees a `mut` text") };
        let old = std::mem::replace(at_mut(&mut s.borrow_mut(), &path), text);
        self.drop_value(old, span)?;
        Ok(Value::Bool(true))
    }

    fn func_of(&self, target: &FnRef) -> &'a Func {
        match target {
            FnRef::Named(name) => self.funcs.get(name.as_str()).expect("checker guarantees the function exists"),
            FnRef::Lambda(start, end) => self.lambdas.get(&(*start, *end)).expect("lambda was collected"),
        }
    }

    fn call_value(
        &mut self,
        target: Value,
        this: Option<Value>,
        args: &[Spanned<Expr>],
        span: &Span,
    ) -> RResult<Value> {
        let target = match target {
            Value::Func(target) => target,
            closure => return self.call_closure(closure, args, span),
        };
        let f = self.func_of(&target);
        // (the arguments may call functions too)
        let mut env = self.next_env.take();
        let values = self.eval_args(f, args)?;
        if let Some(of) = match &target {
            FnRef::Named(n) => self.default_env.get(n),
            _ => None,
        } {
            let known = env.get_or_insert_with(HashMap::default);
            for (n, t) in of {
                known.entry(n.clone()).or_insert(self.rt_number(t));
            }
        }
        // (what `inner(args...)` gave on: the types of the values)
        if let Some(given) = self.next_env.take() {
            env.get_or_insert_with(HashMap::default).extend(given);
        }
        self.next_env = env;
        self.call_func(f, this, values, span)
    }

    /// A closure: a struct named after its place in the source, with one field for
    /// every variable it uses (a borrow, or the value it took), and as the last one
    /// the constant parameters of the generic function around it.
    fn closure_value(&mut self, span: &Span) -> RResult<Value> {
        let mut fields = Vec::new();
        for c in &self.info.closures[&(span.start, span.end)].captures {
            let place = |i: &mut Self| i.expr_ref(&c.from);
            fields.push(match (&c.kept, &c.from.0) {
                (Kept::Borrow, _) => {
                    let (s, path) = place(self)?;
                    Value::Ref(s, path)
                }
                (Kept::Copy | Kept::Lent(_), Expr::Var(name)) => {
                    let s = self.slot_of(name);
                    if c.kept == Kept::Copy {
                        self.lookup(name)
                    } else {
                        let v = s.borrow().clone();
                        v
                    }
                }
                // The borrow in a field (`&'a Player p;`): the place it points to.
                (Kept::Lent(_), _) => {
                    let (s, path) = place(self)?;
                    let v = at(&s.borrow(), &path).clone();
                    if matches!(v, Value::Ref(..)) { v } else { Value::Ref(s, path) }
                }
                (Kept::Copy, _) => {
                    let (s, path) = place(self)?;
                    let v = at(&s.borrow(), &path).clone();
                    v
                }
                // Given away: the place is left empty (a captured one is the closure's field).
                (Kept::Moved, _) => {
                    let (s, path) = place(self)?;
                    let v = std::mem::replace(at_mut(&mut s.borrow_mut(), &path), Value::Void);
                    v
                }
            });
        }
        let env = self.genv.last().cloned().unwrap_or_default();
        fields.push(Value::Tuple(env.into_iter().map(|(n, v)| Value::Tuple(vec![Value::Str(n), Value::Int(v, Type::I128)])).collect()));
        Ok(Value::Struct(format!("#closure:{}:{}", span.start, span.end).into(), fields))
    }

    /// Calls a closure that the call takes (`FnOnce`): what is left of it ends with the call.
    fn call_taken(&mut self, target: Value, args: &[Spanned<Expr>], span: &Span) -> RResult<Value> {
        let s = slot(target);
        let v = self.call_closure(Value::Ref(s.clone(), Vec::new()), args, span);
        let rest = std::mem::replace(&mut *s.borrow_mut(), Value::Void);
        self.clean(v, |i| i.drop_value(rest, span))
    }

    /// Calls a closure: a borrow of the place it is in, or a new one.
    fn call_closure(&mut self, target: Value, args: &[Spanned<Expr>], span: &Span) -> RResult<Value> {
        let (s, path) = match target {
            Value::Ref(s, path) => (s, path),
            v => {
                let s = slot(v);
                self.temps.push(s.clone());
                (s, Vec::new())
            }
        };
        let key = closure_key(at(&s.borrow(), &path));
        let Some(key) = key else {
            let v = at(&s.borrow(), &path).clone();
            return self.call_value(v, None, args, span);
        };
        let f = *self.lambdas.get(&key).expect("lambda was collected");
        let closure = &self.info.closures[&key];
        let values = self.eval_args(f, args)?;
        let mut captures = Vec::new();
        for (i, KeptPart { name, kept, .. }) in closure.captures.iter().enumerate() {
            let mut p = path.clone();
            p.push(i);
            let field = if closure.once {
                // It is called only once: the body owns what the closure kept.
                std::mem::replace(at_mut(&mut s.borrow_mut(), &p), Value::Void)
            } else {
                at(&s.borrow(), &p).clone()
            };
            let inside = matches!(kept, Kept::Copy | Kept::Moved) && !closure.once;
            captures.push((name.clone(), if inside { Value::Ref(s.clone(), p) } else { field }));
        }
        let mut p = path;
        p.push(closure.captures.len());
        if let Value::Tuple(env) = at(&s.borrow(), &p) {
            let env = env.iter().filter_map(|x| match x {
                Value::Tuple(x) => match &x[..] {
                    [Value::Str(n), Value::Int(v, _)] => Some((n.clone(), *v)),
                    _ => None,
                },
                _ => None,
            });
            self.next_env = Some(env.collect());
        }
        self.next_captures = captures;
        self.call_func(f, None, values, span)
    }

    /// The values of the arguments of a call of `f`; `inner(args...)` gives on the
    /// values of this function's pack (and their types at run time).
    fn eval_args(&mut self, f: &Func, args: &[Spanned<Expr>]) -> RResult<Vec<Value>> {
        let mut values = Vec::with_capacity(args.len());
        let variadic = f.params.last().is_some_and(|p| p.pack);
        for (i, a) in args.iter().enumerate() {
            let Some(p) = f.params.get(i).or(if variadic { f.params.last() } else { None }) else { break };
            let spread = match &a.0 {
                Expr::Spread(n) => Some(n),
                Expr::MutOf(i) => match &i.0 {
                    Expr::Spread(n) => Some(n),
                    _ => None,
                },
                _ => None,
            };
            if let Some(n) = spread {
                // `inner(args...)`: the values of this function's pack, and their types at run time.
                let Value::Tuple(items) = deref(self.read_var(n)) else { unreachable!("a pack is a tuple") };
                let (outer, inner) = (self.pack_type.last().cloned().flatten(), f.params.last().map(|p| pack_type_name(&p.ty.0)));
                if let (Some(outer), Some(inner)) = (outer, inner) {
                    let mut env = self.next_env.take().unwrap_or_default();
                    for k in 0..items.len() {
                        if let Some(v) = self.genv.last().and_then(|e| e.get(&format!("{outer}#{k}"))).copied() {
                            env.insert(format!("{inner}#{k}"), v);
                        }
                        if let Some(v) = self.genv.last().and_then(|e| e.get(&size_param(&format!("{outer}#{k}")))).copied() {
                            env.insert(size_param(&format!("{inner}#{k}")), v);
                        }
                    }
                    self.next_env = Some(env);
                }
                values.extend(items);
                continue;
            }
            let v = match self.eval(a) {
                Ok(v) => v,
                Err(e) => {
                    let given = values.into_iter().zip(&f.params).filter(|(_, p)| p.mode == Mode::Own).map(|(v, _)| v).collect();
                    return self.give_up(given, e);
                }
            };
            values.push(match v {
                // The function may give a borrow of a part of it, so it lives for the statement.
                v @ (Value::Array(_) | Value::Struct(..) | Value::Tuple(_)) if is_fresh(&a.0) && p.mode != Mode::Own => {
                    let s = slot(v);
                    self.temps.push(s.clone());
                    Value::Ref(s, Vec::new())
                }
                v if is_fresh(&a.0) && p.mode != Mode::Own => self.lend_temp(v),
                v => v,
            });
        }
        Ok(values)
    }

    fn method_call(
        &mut self,
        recv: &Spanned<Expr>,
        method: &Spanned<String>,
        args: &[Spanned<Expr>],
        span: &Span,
    ) -> RResult<Value> {
        let is_place = matches!(recv.0, Expr::Var(_) | Expr::Field { .. } | Expr::Index { .. }) || is_deref_place(&recv.0);
        match method.0.as_str() {
            // `x.copy()` – values are copied when read.
            "copy" => {
                let v = self.eval(recv)?;
                let c = self.copy_value(deref(v.clone()), span)?;
                if is_fresh(&recv.0) {
                    self.drop_value(v, span)?;
                }
                return Ok(c);
            }
            _ => {}
        }
        if let Some(key) = self.info.builtin_statics.get(&(span.start, span.end)).cloned() {
            // `string::format(...)`: a function from an `impl` for a built-in type.
            return self.call_value(Value::Func(FnRef::Named(key)), None, args, span);
        }
        if self.info.enum_statics.contains_key(&(span.start, span.end)) {
            return self.enum_static(args, span);
        }
        if let Some(param) = self.info.trait_statics.get(&(span.start, span.end)).cloned() {
            // `T::make()`: the function of the type `T` is here.
            let Some(id) = self.genv.last().and_then(|e| e.get(&param)).copied() else {
                return Err(runtime_error(span, format!("the interpreter does not know the type `{param}` here; the native compiler does (`flint run`)")));
            };
            let tname = self.rt_name(id);
            // `(i32, f64)::make()`: the function of the impl that fits this tuple.
            if tname.starts_with('(') || tname.starts_with("Result<") {
                let Some((owner, env)) = self.tuple_impl_of(&tname, |o| self.funcs.contains_key(format!("{o}::{}", method.0).as_str())) else {
                    return Err(runtime_error(span, format!("the interpreter does not know the type `{param}` = `{tname}` here; the native compiler does (`flint run`)")));
                };
                let f = self.funcs[format!("{owner}::{}", method.0).as_str()];
                let values = self.eval_args(f, args)?;
                self.next_env = Some(env);
                return self.call_func(f, None, values, span);
            }
            // `T[N]::default()` with `T = u8[3]`: the function of `impl<T, usize N> ... for T[N]`.
            if let Some((elem, len)) = tname.strip_suffix(']').and_then(|t| t.rsplit_once('[')) {
                let found = self.funcs.keys().find_map(|k| {
                    let (owner, m) = k.rsplit_once("::")?;
                    let (p, n) = owner.strip_suffix(']')?.rsplit_once('[')?;
                    (!n.is_empty() && m == method.0).then(|| (k.to_string(), p.to_string(), n.to_string()))
                });
                if let Some((key, p, n)) = found {
                    let mut env = HashMap::default();
                    env.insert(n, len.parse::<i128>().unwrap_or(0));
                    env.insert(p, self.rt_number(elem));
                    self.next_env = Some(env);
                    return self.call_value(Value::Func(FnRef::Named(key)), None, args, span);
                }
            }
            // A generic struct (`List<i32>`): its functions are named without the
            // type arguments, which the call gets in its environment.
            let base = tname.split('<').next().unwrap_or(&tname).to_string();
            // (`Self` in the default body of the trait)
            self.next_env = Some(HashMap::from_iter([("Self".to_string(), id)]));
            if let (Some(inner), Some(params)) = (tname.strip_suffix('>').and_then(|t| t.split_once('<')).map(|x| x.1), self.info.type_params.get(&base)) {
                let mut env = HashMap::from_iter([("Self".to_string(), id)]);
                for (p, a) in params.iter().zip(split_top(inner)) {
                    let v = match a.parse::<i128>() {
                        Ok(n) => n,
                        Err(_) => self.rt_number(a.trim()),
                    };
                    env.insert(p.clone(), v);
                }
                self.next_env = Some(env);
            }
            let mut name = format!("{base}::{}", method.0);
            if !self.funcs.contains_key(name.as_str()) || self.plain_method(&method.0, span) == Some(false) {
                // A function of a generic trait (`code[f64]`) or of a blanket impl (`T::code`).
                if let Some((key, own)) = self.method_variant(&base, &method.0, span) {
                    let env = self.next_env.get_or_insert_with(HashMap::default);
                    if let Some((owner, _)) = crate::ast::split_method(&key).filter(|o| self.info.blanket_methods.get(o.1).is_some_and(|x| x == o.0)) {
                        env.insert(owner.to_string(), id);
                    }
                    let own: Vec<_> = own.into_iter().map(|(n, t)| { let v = t.parse().unwrap_or_else(|_| self.rt_number(&t)); (n, v) }).collect();
                    self.next_env.get_or_insert_with(HashMap::default).extend(own);
                    name = key;
                }
            }
            return self.call_value(Value::Func(FnRef::Named(name)), None, args, span);
        }
        if self.info.builtins.contains(&(span.start, span.end)) {
            if method.0 == "isNull" {
                let v = deref(self.eval(recv)?);
                return Ok(Value::Bool(matches!(v, Value::Ptr(Ptr::Addr(0, _)))));
            }
            if method.0 == "readVolatile" || method.0 == "readUnaligned" {
                return Ok(deref(self.eval(&(Expr::Deref(Box::new(recv.clone())), span.clone()))?));
            }
            if method.0 == "writeVolatile" || method.0 == "writeUnaligned" {
                let v = deref(self.eval(&args[0])?);
                let (s, path) = self.expr_ref(&(Expr::Deref(Box::new(recv.clone())), span.clone()))?;
                *at_mut(&mut s.borrow_mut(), &path) = v;
                return Ok(Value::Void);
            }
            return self.builtin_method(recv, method, args, span);
        }

        // The struct the method belongs to, and how the receiver can be reached.
        let (struct_name, loc, value) = if self.info.derefs.contains_key(&(method.1.start, method.1.end)) {
            // `b.heal(5)` on a `Box<Player>`: the method of the value inside.
            let base = if is_place {
                let (s, path) = self.expr_ref(recv)?;
                Value::Ref(s, path)
            } else {
                let v = self.eval(recv)?;
                if is_fresh(&recv.0) { self.lend_temp(v) } else { v }
            };
            match self.open_derefs(&method.1, base)? {
                Value::Ref(s, path) => {
                    let name = match at(&s.borrow(), &path) {
                        Value::Struct(n, _) => n.clone(),
                        Value::Enum(e, ..) => Rc::<str>::from(e.name.as_str()),
                        // `name.trim()` on a `String`: a trait method of `string`.
                        v => self.impl_of_builtin(v, method)?.or_else(|| builtin_name(v)).expect("checker guarantees a struct"),
                    };
                    (name, Some((s, path)), None)
                }
                v => {
                    let v = deref(v);
                    let name = match &v {
                        Value::Struct(n, _) => n.clone(),
                        Value::Enum(e, ..) => Rc::<str>::from(e.name.as_str()),
                        v => self.impl_of_builtin(v, method)?.or_else(|| builtin_name(v)).expect("checker guarantees a struct"),
                    };
                    (name, None, Some(v))
                }
            }
        } else if let Some(owner) = self.info.slice_methods.get(&(method.1.start, method.1.end)).filter(|o| o.ends_with("[]")).cloned() {
            // A slice; what is lent as one (a `List` given to a `T[]` parameter)
            // is seen as its elements.
            let base = if is_place {
                let (s, path) = self.expr_ref(recv)?;
                Value::Ref(s, path)
            } else {
                let v = self.eval(recv)?;
                if is_fresh(&recv.0) { self.lend_temp(v) } else { v }
            };
            let (s, path, start, len) = self.value_window(base, span)?;
            (Rc::from(owner.as_str()), None, Some(Value::Slice(s, path, start, len)))
        } else if is_place {
            let (s, path) = self.expr_ref(recv)?;
            let found = match at(&s.borrow(), &path) {
                Value::Struct(n, _) => Ok(n.clone()),
                v @ Value::Enum(e, ..) if self.own_method(v, &method.0) || self.blanket_has(&method.0) => Ok(Rc::<str>::from(e.name.as_str())),
                other => Err(deref(other.clone())),
            };
            match found {
                Ok(name) => (name, Some((s, path)), None),
                // `x.twice()` with `impl Twice for i32`.
                Err(v) => match self.impl_of_builtin(&v, method)? {
                    Some(name) => (name, Some((s, path)), None),
                    // A method of a blanket impl (`impl<T> Borrow<T> for T`) on a built-in type.
                    None if self.blanket_has(&method.0) && self.value_type(&v).is_some() => (Rc::from(self.value_type(&v).unwrap()), Some((s, path)), None),
                    // A built-in type in generic code (`a.compare(b)` with `T` = `i32`).
                    None => return self.builtin_trait_call(v, method, args, span),
                },
            }
        } else {
            let raw = self.eval(recv)?;
            let v = deref(raw.clone());
            let name = match &v {
                Value::Struct(n, _) => n.clone(),
                Value::Enum(e, ..) if self.own_method(&v, &method.0) || self.blanket_has(&method.0) => Rc::<str>::from(e.name.as_str()),
                _ => match self.impl_of_builtin(&v, method)? {
                    Some(n) => n,
                    None if self.blanket_has(&method.0) && self.value_type(&v).is_some() => Rc::from(self.value_type(&v).unwrap()),
                    None => return self.builtin_trait_call(v, method, args, span),
                },
            };
            match raw {
                // A borrow returned by a call: the method works on the borrowed value.
                Value::Ref(s, path) => (name, Some((s, path)), None),
                _ => (name, None, Some(v)),
            }
        };

        let mut key = format!("{struct_name}::{}", method.0);
        let mut owner: Rc<str> = struct_name.clone();
        let mut own_args = Vec::new();
        if !self.funcs.contains_key(key.as_str()) || self.plain_method(&method.0, &method.1) == Some(false) {
            // Generic code calling a method of a generic trait the type has
            // several impls of (`x.scale(2.0)`): the impl's method (`scale[f64]`);
            // or a method of a blanket impl (`T::borrow[T]`).
            if let Some((v, args)) = self.method_variant(&struct_name, &method.0, span) {
                own_args = args;
                let m = self.info.blanket_methods.iter().find(|(m, o)| v == format!("{o}::{m}"));
                if let Some((_, o)) = m {
                    owner = Rc::from(o.as_str());
                }
                key = v;
            }
        }
        let Some(&f) = self.funcs.get(key.as_str()) else {
            // A field holding a function.
            let target = match (loc, value) {
                (Some((s, mut path)), _) => {
                    let index = self.field_index(at(&s.borrow(), &path), &method.0);
                    path.push(index);
                    let target = at(&s.borrow(), &path).clone();
                    if closure_key(&target).is_none() {
                        target
                    } else if self.info.moves.contains(&(recv.1.start, method.1.end)) {
                        let v = std::mem::replace(at_mut(&mut s.borrow_mut(), &path), Value::Void);
                        return self.call_taken(v, args, span);
                    } else {
                        Value::Ref(s, path)
                    }
                }
                (None, Some(v)) => {
                    let index = self.field_index(&v, &method.0);
                    match v {
                        Value::Struct(_, mut fields) => fields.swap_remove(index),
                        _ => unreachable!(),
                    }
                }
                (None, None) => unreachable!(),
            };
            return self.call_value(target, None, args, span);
        };

        // How the method takes `this` is decided by its declaration; the checker
        // made sure the receiver fits.
        let mname = key[owner.len() + 2..].to_string();
        let takes_ref = if self.receivers.contains_key(&(owner.to_string(), mname.clone())) {
            self.method_takes_ref(&owner, &mname)
        } else {
            self.method_takes_ref(&struct_name, &method.0)
        };
        let this = match (takes_ref, loc, value) {
            (true, Some((s, path)), _) => Value::Ref(s, path),
            (false, Some((s, path)), _) => {
                if self.info.moves.contains(&(recv.1.start, recv.1.end)) {
                    // `own this`: the variable gives its value away.
                    std::mem::replace(at_mut(&mut s.borrow_mut(), &path), Value::Void)
                } else {
                    at(&s.borrow(), &path).clone()
                }
            }
            (true, None, Some(v)) => self.lend_temp(v),
            (false, None, Some(v)) => v,
            _ => unreachable!("checker guarantees a valid receiver"),
        };
        let tuple = match deref(this.clone()) {
            v @ (Value::Tuple(_) | Value::Result(..)) => self.tuple_impl(&v, method)?,
            _ => None,
        };
        let values = match self.eval_args(f, args) {
            Ok(v) => v,
            Err(e) if self.own_receivers.contains(&(f as *const Func)) => return self.give_up(vec![this], e),
            Err(e) => return Err(e),
        };
        if let Some(env) = self.env_of_this(&key, &this) {
            self.next_env.get_or_insert_with(HashMap::default).extend(env);
        }
        if !own_args.is_empty() {
            let env: Vec<(String, i128)> = own_args.iter().map(|(n, t)| (n.clone(), t.parse().unwrap_or_else(|_| self.rt_number(t)))).collect();
            self.next_env.get_or_insert_with(HashMap::default).extend(env);
        }
        if let Some(env) = self.default_env.get(&key) {
            let env: Vec<(String, i128)> = env.iter().map(|(n, t)| (n.clone(), self.rt_number(t))).collect();
            self.next_env.get_or_insert_with(HashMap::default).extend(env);
        }
        if let Some((_, env)) = tuple {
            // The parameters of `impl<A, B> ... for (A, B)`, where the call does not know them.
            let known = self.info.generic_args.get(&(span.start, span.end)).cloned().unwrap_or_default();
            let has = |c: &Self, n: &str| known.iter().any(|(k, a)| k == n && c.knows_arg(a));
            let env: Vec<_> = env.into_iter().filter(|(n, _)| !has(self, n)).collect();
            self.next_env.get_or_insert_with(HashMap::default).extend(env);
        }
        self.call_func(f, Some(this), values, span)
    }

    /// The constant parameters of a method of a generic struct: the lengths
    /// of the fields of `this` that hold them.
    fn env_of_this(&self, key: &str, this: &Value) -> Option<HashMap<String, i128>> {
        // `impl<T, usize N> ... for T[N]`: `N` is the length of the array.
        if let Some((owner, _)) = key.split_once("]::") {
            if let Some((_, len)) = owner.split_once('[').filter(|(_, l)| !l.is_empty()) {
                let n = match deref(this.clone()) {
                    Value::Array(items) => items.len() as i128,
                    _ => 0,
                };
                return Some(HashMap::from_iter([(len.to_string(), n)]));
            }
        }
        let consts = self.info.method_consts.get(key)?;
        let v = deref(this.clone());
        let Value::Struct(_, fields) = &v else { return None };
        Some(
            consts
                .iter()
                .map(|(n, f)| {
                    let len = match fields.get(*f).cloned().map(deref) {
                        Some(Value::Array(items)) => items.len() as i128,
                        Some(Value::Int(v, _)) => v,
                        _ => 0,
                    };
                    (n.clone(), len)
                })
                .collect(),
        )
    }

    /// `Type::m[args]` for a call of `m` from generic code: the only one, or
    /// the one for the trait arguments the checker knew there.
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
        Some(self.hint_here(hint).replace(' ', "") == self.hint_here(default).replace(' ', ""))
    }

    /// A hint with the types its type parameters have here.
    fn hint_here(&self, hint: &str) -> String {
        let Some(env) = self.genv.last() else { return hint.to_string() };
        // (all at once: the type of one may have a name like another one)
        crate::native::replace_words(hint, |w| {
            let id = *env.get(w)?;
            (id >= 0 && (id as usize) < self.info.rt_enums.len() + self.more_types.borrow().len()).then(|| self.rt_name(id))
        })
    }

    /// Also what the parameters only the trait's arguments use (`T` of `Mix<G<T>>`) are here.
    fn method_variant(&self, type_name: &str, method: &str, span: &Span) -> Option<(String, Vec<(String, String)>)> {
        let prefix = format!("{type_name}::{method}[");
        // (the function, the trait's arguments in its name)
        let mut found: Vec<(String, String)> = self
            .funcs
            .keys()
            .filter(|k| k.starts_with(&prefix))
            .map(|k| (k.to_string(), k[prefix.len()..k.len() - 1].to_string()))
            .collect();
        found.sort();
        // Methods of blanket impls (`impl<T> Borrow<T> for T`), with `T` = this type.
        let mut blanket: Vec<(String, String)> = self
            .info
            .blanket_methods
            .iter()
            .filter_map(|(m, owner)| {
                let args = if m == method {
                    String::new()
                } else {
                    m.strip_prefix(method)?.strip_prefix('[')?.strip_suffix(']')?.to_string()
                };
                Some((format!("{owner}::{m}"), replace_word(&args, owner, type_name)))
            })
            .collect();
        blanket.sort();
        found.extend(blanket);
        if let Some(hint) = self.info.variant_hints.get(&(span.start, span.end)) {
            // Type parameters in the hint (`Q` of `K : Borrow<Q>`): their types here.
            let hint = self.hint_here(hint);
            let norm = |s: &str| s.replace(' ', "");
            let want = norm(&hint);
            let last = |s: &str| s.split(',').map(|p| p.trim().rsplit("::").next().unwrap_or(p).to_string()).collect::<Vec<_>>().join(",");
            if let Some((k, _)) = found.iter().find(|(_, a)| norm(a) == want || last(a).replace(' ', "") == last(&hint).replace(' ', "")) {
                return Some((k.clone(), Vec::new()));
            }
            // `impl<T> Mix<G<T>> for A`: for the arguments `G<bool>`.
            for short in [false, true] {
                let fits = |(k, a): &&(String, String)| {
                    let key = k.split_once(&format!("::{method}[")).map(|(_, r)| format!("[{r}")).unwrap_or_default();
                    crate::native::fits_pattern(a, &hint, self.info.variant_params.get(&key)?, short).map(|env| (k.clone(), env))
                };
                if let Some((k, env)) = found.iter().find_map(|f| fits(&f)) {
                    return Some((k, env));
                }
            }
        }
        found.first().map(|(k, _)| (k.clone(), Vec::new()))
    }

    /// Calls a trait method on a value: a struct's own method, or the
    /// built-in one of a built-in type.
    fn call_trait_method(&mut self, this: Value, method: &str, args: Vec<Value>, span: &Span) -> RResult<Value> {
        let this = deref(this);
        let name = match &this {
            Value::Struct(name, _) => name.clone(),
            Value::Enum(e, ..) if self.own_method(&this, method) => Rc::<str>::from(e.name.as_str()),
            _ => return builtin_trait_value(&this, method, args.first()),
        };
        let key = format!("{name}::{method}");
        let f = *self.funcs.get(key.as_str()).expect("checker guarantees the trait method");
        self.next_env = self.env_of_this(&key, &this);
        self.call_func(f, Some(this), args, span)
    }

    /// `compare`, `equals`, `toString` of a built-in type, reached from generic code.
    fn builtin_trait_call(&mut self, v: Value, method: &Spanned<String>, args: &[Spanned<Expr>], span: &Span) -> RResult<Value> {
        if method.0 == "index" {
            if let Value::Enum(_, i, _) = v {
                return Ok(Value::UInt(i as u128, Type::Usize));
            }
        }
        if method.0 == "toString" {
            let text = self.show(v, span)?.to_string();
            return self.new_string(text, span);
        }
        let other = match args.first() {
            Some(a) => Some(deref(self.eval(a)?)),
            None => None,
        };
        if method.0 == "equals" {
            let other = other.expect("checker guarantees an argument");
            return Ok(Value::Bool(self.eq_values(&v, &other, span)?));
        }
        builtin_trait_value(&v, &method.0, other.as_ref())
    }

    /// The value made ready for printing: structs become the text of their
    /// `toString()` (trait `Printable`), also inside tuples, arrays and enums.
    fn show(&mut self, v: Value, span: &Span) -> RResult<Value> {
        Ok(match v {
            Value::Ref(..) => return self.show(deref(v), span),
            // A borrow `&T` prints its value (the checker lets no raw pointer here).
            Value::Ptr(_) => {
                let (s, path) = self.ptr_target(v, span)?;
                return self.show(Value::Ref(s, path), span);
            }
            Value::Struct(..) if self.is_text_value(&v) => self.as_text(v)?,
            Value::Struct(..) => self.write_text(v, span)?,
            Value::Tuple(items) if items.iter().any(has_struct) => {
                let mut out = Vec::new();
                for i in items {
                    out.push(self.show(i, span)?);
                }
                Value::Tuple(out)
            }
            Value::Array(items) if items.iter().any(has_struct) => {
                let mut out = Vec::new();
                for i in items {
                    out.push(self.show(i, span)?);
                }
                Value::Array(out)
            }
            Value::Slice(s, path, start, len) => {
                let items = match at(&s.borrow(), &path) {
                    Value::Array(items) => items[start..start + len].to_vec(),
                    _ => unreachable!("a slice points into an array"),
                };
                self.show(Value::Array(items), span)?
            }
            Value::Enum(..) if self.own_method(&v, "write") => self.write_text(v, span)?,
            Value::Enum(e, i, data) if data.iter().any(has_struct) => {
                let mut out = Vec::new();
                for d in data {
                    out.push(self.show(d, span)?);
                }
                Value::Enum(e, i, out)
            }
            v => v,
        })
    }

    /// `==` that uses `equals` (trait `Equatable`) for structs, also inside
    /// tuples, arrays and enums.
    fn eq_values(&mut self, a: &Value, b: &Value, span: &Span) -> RResult<bool> {
        match (a, b) {
            (Value::Ref(..), _) | (_, Value::Ref(..)) => self.eq_values(&deref(a.clone()), &deref(b.clone()), span),
            (Value::Slice(..), _) if slice_elems(a).is_some() => self.eq_values(&Value::Array(slice_elems(a).unwrap()), b, span),
            (_, Value::Slice(..)) if slice_elems(b).is_some() => self.eq_values(a, &Value::Array(slice_elems(b).unwrap()), span),
            (Value::Struct(..), _) => {
                let r = self.call_trait_method(a.clone(), "equals", vec![b.clone()], span)?;
                Ok(matches!(r, Value::Bool(true)))
            }
            (Value::Tuple(x), Value::Tuple(y)) | (Value::Array(x), Value::Array(y)) => {
                if x.len() != y.len() {
                    return Ok(false);
                }
                for (p, q) in x.iter().zip(y) {
                    if !self.eq_values(p, q, span)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            (Value::Enum(..), _) if self.own_method(a, "equals") => {
                let r = self.call_trait_method(a.clone(), "equals", vec![b.clone()], span)?;
                Ok(matches!(r, Value::Bool(true)))
            }
            (Value::Enum(_, i, x), Value::Enum(_, j, y)) if has_struct(a) => {
                if i != j || x.len() != y.len() {
                    return Ok(false);
                }
                for (p, q) in x.iter().zip(y) {
                    if !self.eq_values(p, q, span)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            _ => Ok(values_equal(a, b)),
        }
    }

    /// `a.compare(b)` against 0; tuples, arrays and slices as their impls in `std::core` do it.
    fn order_values(&mut self, a: &Value, b: &Value, span: &Span) -> RResult<Ordering> {
        match (a, b) {
            (Value::Ref(..), _) | (_, Value::Ref(..)) => self.order_values(&deref(a.clone()), &deref(b.clone()), span),
            (Value::Slice(..), _) if slice_elems(a).is_some() => self.order_values(&Value::Array(slice_elems(a).unwrap()), b, span),
            (_, Value::Slice(..)) if slice_elems(b).is_some() => self.order_values(a, &Value::Array(slice_elems(b).unwrap()), span),
            (Value::Tuple(x), Value::Tuple(y)) | (Value::Array(x), Value::Array(y)) => {
                for (p, q) in x.iter().zip(y) {
                    let c = self.order_values(p, q, span)?;
                    if c != Ordering::Equal {
                        return Ok(c);
                    }
                }
                Ok(x.len().cmp(&y.len()))
            }
            _ => match self.call_trait_method(a.clone(), "compare", vec![b.clone()], span)? {
                Value::Int(c, _) => Ok(c.cmp(&0)),
                _ => unreachable!("compare returns i32"),
            },
        }
    }

    /// `toString()`, `i32::parse(text)`, and the methods of `Result`.
    fn builtin_method(
        &mut self,
        recv: &Spanned<Expr>,
        method: &Spanned<String>,
        args: &[Spanned<Expr>],
        span: &Span,
    ) -> RResult<Value> {
        match method.0.as_str() {
            "index" => match deref(self.eval(recv)?) {
                Value::Enum(_, i, _) => Ok(Value::UInt(i as u128, Type::Usize)),
                _ => unreachable!("checker guarantees an enum"),
            },
            "format" if matches!(&recv.0, Expr::Var(n) if n == "string") => {
                let text = self.format_args(args, span)?;
                self.new_string(text, span)
            }
            // `out.format(text, args...)`, `out.write(value)` on a `Writer`.
            "format" | "write" => {
                let text = if method.0 == "format" {
                    self.format_args(args, span)?
                } else {
                    let v = self.eval(&args[0])?;
                    let shown = self.show(deref(v.clone()), span)?.to_string();
                    if is_fresh(&args[0].0) {
                        self.drop_value(v, span)?;
                    }
                    shown
                };
                let (s, path) = self.expr_ref(recv)?;
                let (s, path) = follow_ref(s, path);
                if let Value::Str(buf) = at_mut(&mut s.borrow_mut(), &path) {
                    buf.push_str(&text);
                }
                Ok(Value::Void)
            }
            "parse" => {
                let Expr::Var(type_name) = &recv.0 else { unreachable!() };
                let t = Type::from_name(type_name).expect("checker guarantees a type");
                let Value::Str(text) = deref(self.eval(&args[0])?) else { unreachable!() };
                Ok(match parse_value(&text, t) {
                    Ok(v) => Value::Result(true, Box::new(v)),
                    Err(e) => Value::Result(false, Box::new(Value::Str(e))),
                })
            }
            "toString" => {
                let v = self.eval(recv)?;
                let text = self.show(deref(v.clone()), span)?.to_string();
                if is_fresh(&recv.0) {
                    self.drop_value(v, span)?;
                }
                self.new_string(text, span)
            }
            "compare" | "equals" => {
                let v = deref(self.eval(recv)?);
                self.builtin_trait_call(v, method, args, span)
            }
            "isSome" | "isNone" | "isOk" | "isErr" => {
                let v = self.eval(recv)?;
                let r = match deref(v.clone()) {
                    Value::Enum(e, i, _) => (e.variants[i].name == "Some") == (method.0 == "isSome"),
                    Value::Result(ok, _) => ok == (method.0 == "isOk"),
                    _ => unreachable!(),
                };
                // `map.take(k).isSome()`: the new value is cleaned up here.
                if is_fresh(&recv.0) {
                    self.drop_value(v, span)?;
                }
                Ok(Value::Bool(r))
            }
            "or" => match deref(self.eval(recv)?) {
                Value::Result(true, v) => Ok(*v),
                Value::Enum(e, i, mut data) if e.variants[i].name == "Some" => Ok(data.swap_remove(0)),
                // `m.get(k).or(other)`: a borrow of `other`.
                Value::Enum(..) if self.info.kept_borrows.contains(&(span.start, span.end)) => {
                    let v = self.eval(&args[0])?;
                    Ok(if self.lent_as_copy(&args[0], &v) { deref(v) } else { v })
                }
                Value::Enum(..) => Ok(deref(self.eval(&args[0])?)),
                Value::Result(false, _) => Ok(deref(self.eval(&args[0])?)),
                _ => unreachable!(),
            },
            "unwrap" | "expect" => {
                let v = deref(self.eval(recv)?);
                // The message is made first, also when nothing is wrong (like Rust).
                let text = match args.first() {
                    Some(a) => Some(deref(self.eval(a).and_then(|v| self.as_text(v))?)),
                    None => None,
                };
                let problem = match v {
                    Value::Result(true, v) => return Ok(*v),
                    Value::Enum(e, i, mut data) if e.variants[i].name == "Some" => return Ok(data.swap_remove(0)),
                    Value::Enum(..) => "the value is `None`".to_string(),
                    Value::Result(false, e) => {
                        let e = self.show(*e, span)?;
                        format!("the result is the error `{e}`")
                    }
                    _ => unreachable!(),
                };
                let msg = match text {
                    Some(Value::Str(m)) => format!("panic: {m} ({problem})"),
                    Some(_) => unreachable!("checker guarantees a string"),
                    None => format!("panic: `unwrap()` failed: {problem}"),
                };
                let mut d = runtime_error(span, msg);
                d.label("the program stopped here");
                Err(d)
            }
            _ => Err(runtime_error(span, format!("unknown built-in method `{}`", method.0))),
        }
    }

    /// Whether an enum value has its own method `method` (from an `impl`).
    fn own_method(&self, v: &Value, method: &str) -> bool {
        match deref(v.clone()) {
            Value::Enum(e, ..) => self.funcs.contains_key(format!("{}::{method}", e.name).as_str()),
            _ => false,
        }
    }

    /// Whether a blanket impl (`impl<T> Borrow<T> for T`) has a method `m` (or `m[...]`).
    fn blanket_has(&self, m: &str) -> bool {
        self.info.blanket_methods.keys().any(|k| k == m || k.strip_prefix(m).is_some_and(|r| r.starts_with('[')))
    }

    fn method_takes_ref(&self, struct_name: &str, method: &str) -> bool {
        self.receivers
            .get(&(struct_name.to_string(), method.to_string()))
            .copied()
            .unwrap_or(false)
    }
}

/// `i32::parse(text)`: the number in `text` (spaces around it are ignored), or a
/// message saying why it is not one.
fn parse_value(text: &str, t: Type) -> Result<Value, String> {
    let s = text.trim();
    // The messages are fixed texts (no part of the input), like Rust's
    // parse errors: an error `string` never needs the heap.
    let invalid = || format!("the text is not a valid {t}");
    if t == Type::Bool {
        return match s {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            _ => Err(invalid()),
        };
    }
    if t.is_float() {
        let v: f64 = s.parse().map_err(|_| invalid())?;
        if !v.is_finite() && !s.chars().any(|c| c.is_ascii_alphabetic()) {
            return Err(format!("the number does not fit into {t}"));
        }
        return Ok(Value::Float(round(v, t), t));
    }
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(invalid());
    }
    let too_big = || format!("the number does not fit into {t}");
    if t.is_signed_int() {
        let v: i128 = s.parse().map_err(|_| too_big())?;
        let (min, max) = t.signed_bounds();
        if v < min || v > max {
            return Err(too_big());
        }
        Ok(Value::Int(v, t))
    } else {
        if s.starts_with('-') {
            return Err(format!("a negative number does not fit into {t}"));
        }
        let v: u128 = s.trim_start_matches('+').parse().map_err(|_| too_big())?;
        if v > t.unsigned_max() {
            return Err(too_big());
        }
        Ok(Value::UInt(v, t))
    }
}

/// `==` on tuples and arrays: element by element.
/// Whether a value holds a struct (directly or inside tuples, arrays, enums).
fn has_struct(v: &Value) -> bool {
    match v {
        Value::Struct(..) => true,
        Value::Ref(..) => has_struct(&deref(v.clone())),
        // An enum may have its own `toString` / `equals` (`impl ... for Shape`).
        Value::Enum(..) => true,
        // A borrow `&T`.
        Value::Ptr(_) => true,
        Value::Tuple(items) | Value::Array(items) => items.iter().any(has_struct),
        Value::Slice(..) => slice_elems(v).is_some_and(|items| items.iter().any(has_struct)),
        _ => false,
    }
}

/// The elements of a slice (`Some(a[1..3])` holds one).
fn slice_elems(v: &Value) -> Option<Vec<Value>> {
    let Value::Slice(s, path, start, len) = v else { return None };
    match at(&s.borrow(), path) {
        Value::Array(items) => Some(items[*start..start + len].to_vec()),
        _ => None,
    }
}

/// `compare` / `equals` of built-in types (numbers, `string`, `bool`, ...).
fn builtin_trait_value(v: &Value, method: &str, other: Option<&Value>) -> RResult<Value> {
    let other = deref(other.expect("checker guarantees an argument").clone());
    if method == "equals" {
        return Ok(Value::Bool(values_equal(v, &other)));
    }
    let o = match (v, &other) {
        (Value::Int(a, _), Value::Int(b, _)) => a.cmp(b),
        (Value::UInt(a, _), Value::UInt(b, _)) => a.cmp(b),
        (Value::Float(a, _), Value::Float(b, _)) => a.partial_cmp(b).unwrap_or(Ordering::Equal),
        (Value::Str(a), Value::Str(b)) => a.cmp(b),
        (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
        (Value::Char(a), Value::Char(b)) => a.cmp(b),
        _ => unreachable!("checker guarantees comparable values"),
    };
    Ok(Value::Int(o as i128, Type::I32))
}

fn values_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Slice(..), _) if slice_elems(a).is_some() => values_equal(&Value::Array(slice_elems(a).unwrap()), b),
        (_, Value::Slice(..)) if slice_elems(b).is_some() => values_equal(a, &Value::Array(slice_elems(b).unwrap())),
        (Value::Tuple(x), Value::Tuple(y)) | (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| values_equal(a, b))
        }
        (Value::Int(x, _), Value::Int(y, _)) => x == y,
        (Value::UInt(x, _), Value::UInt(y, _)) => x == y,
        (Value::Float(x, _), Value::Float(y, _)) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Char(x), Value::Char(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::Enum(_, i, x), Value::Enum(_, j, y)) => {
            i == j && x.len() == y.len() && x.iter().zip(y).all(|(a, b)| values_equal(a, b))
        }
        (Value::Func(_), Value::Func(_)) => false,
        (Value::Ptr(Ptr::Addr(a, _)), Value::Ptr(Ptr::Addr(b, _))) => a == b,
        (
            Value::Ptr(Ptr::Var { slot: s1, path: p1, index: i1, off: o1, .. }),
            Value::Ptr(Ptr::Var { slot: s2, path: p2, index: i2, off: o2, .. }),
        ) => Weak::ptr_eq(s1, s2) && p1 == p2 && i1 == i2 && o1 == o2,
        _ => false,
    }
}

fn binop(a: Value, op: BinOp, b: Value, span: &Span) -> RResult<Value> {
    use BinOp::*;
    let div_zero = || {
        let mut d = runtime_error(span, "division by zero");
        d.label("the right side is 0");
        d
    };

    if matches!(op, Shl | Shr) {
        return shift(a, op, b, span);
    }
    match (&a, &b, op) {
        (Value::Int(x, t), Value::Int(y, _), BitAnd | BitOr | BitXor) => {
            return Ok(Value::Int(bits_op(op, *x as u128, *y as u128) as i128, *t));
        }
        (Value::UInt(x, t), Value::UInt(y, _), BitAnd | BitOr | BitXor) => return Ok(Value::UInt(bits_op(op, *x, *y), *t)),
        (Value::Bool(x), Value::Bool(y), BitAnd | BitOr | BitXor) => {
            return Ok(Value::Bool(bits_op(op, *x as u128, *y as u128) != 0));
        }
        _ => {}
    }
    match (a, b) {
        (Value::Int(x, t), Value::Int(y, _)) => match op {
            Add => signed(x.checked_add(y), t, span),
            Sub => signed(x.checked_sub(y), t, span),
            Mul => signed(x.checked_mul(y), t, span),
            Div if y == 0 => Err(div_zero()),
            Div => signed(x.checked_div(y), t, span),
            Rem if y == 0 => Err(div_zero()),
            Rem => signed(x.checked_rem(y), t, span),
            _ => Ok(Value::Bool(compare(op, x.cmp(&y)))),
        },
        (Value::UInt(x, t), Value::UInt(y, _)) => match op {
            Add => unsigned(x.checked_add(y), t, span),
            Sub => unsigned(x.checked_sub(y), t, span),
            Mul => unsigned(x.checked_mul(y), t, span),
            Div if y == 0 => Err(div_zero()),
            Div => unsigned(x.checked_div(y), t, span),
            Rem if y == 0 => Err(div_zero()),
            Rem => unsigned(x.checked_rem(y), t, span),
            _ => Ok(Value::Bool(compare(op, x.cmp(&y)))),
        },
        (Value::Float(x, t), Value::Float(y, _)) => Ok(match op {
            Add => Value::Float(round(x + y, t), t),
            Sub => Value::Float(round(x - y, t), t),
            Mul => Value::Float(round(x * y, t), t),
            Div => Value::Float(round(x / y, t), t),
            Rem => Value::Float(round(x % y, t), t),
            Eq => Value::Bool(x == y),
            Ne => Value::Bool(x != y),
            Lt => Value::Bool(x < y),
            Gt => Value::Bool(x > y),
            Le => Value::Bool(x <= y),
            Ge => Value::Bool(x >= y),
            And | Or | BitAnd | BitOr | BitXor | Shl | Shr => unreachable!(),
        }),
        (Value::Bool(x), Value::Bool(y)) => Ok(Value::Bool(compare(op, x.cmp(&y)))),
        (Value::Char(x), Value::Char(y)) => Ok(Value::Bool(compare(op, x.cmp(&y)))),
        (Value::Str(x), Value::Str(y)) => match op {
            Add => Ok(Value::Str(x + &y)),
            _ => Ok(Value::Bool(compare(op, x.cmp(&y)))),
        },
        (a @ Value::Tuple(_), b @ Value::Tuple(_))
        | (a @ Value::Array(_), b @ Value::Array(_))
        | (a @ Value::Enum(..), b @ Value::Enum(..))
        | (a @ Value::Ptr(_), b @ Value::Ptr(_)) => {
            let eq = values_equal(&a, &b);
            Ok(Value::Bool(if op == Eq { eq } else { !eq }))
        }
        (a, b) => unreachable!("checker guarantees matching operand types: {a:?} {op:?} {b:?} at {span:?}"),
    }
}

/// `string::format`: fills the format text with the values (C# composite formatting).
fn format_values(text: &str, values: &[Value]) -> Result<String, String> {
    use crate::format::{self, Kind, Piece};
    let pieces = format::parse(text).map_err(|m| format!("wrong format text: {m}"))?;
    let mut out = String::new();
    for p in pieces {
        match p {
            Piece::Text(t) => out.push_str(&t),
            Piece::Hole { index, align, spec } => {
                let Some(v) = values.get(index) else {
                    let have = match values.len() {
                        0 => "no arguments were given after the text".to_string(),
                        1 => "only 1 argument was given".to_string(),
                        n => format!("only {n} arguments were given"),
                    };
                    return Err(format!("the format text uses `{{{index}}}`, but {have}"));
                };
                let v = deref(v.clone());
                let s = match (&v, spec) {
                    (_, None) => v.to_string(),
                    (Value::Int(n, t), Some(sp)) => format::format_int(
                        &format::IntVal { neg: *n < 0, mag: n.unsigned_abs(), bits: int_bits(*t) },
                        &sp,
                    ),
                    (Value::UInt(n, t), Some(sp)) => {
                        format::format_int(&format::IntVal { neg: false, mag: *n, bits: int_bits(*t) }, &sp)
                    }
                    (Value::Float(x, t), Some(sp)) => {
                        format::check_spec(&sp, Kind::Float, t.name())?;
                        let x = if *t == Type::F32 { *x as f32 as f64 } else { *x };
                        format::format_float(x, &sp)
                    }
                    (_, Some(sp)) => {
                        format::check_spec(&sp, Kind::Other, value_kind_name(&v))?;
                        unreachable!()
                    }
                };
                out.push_str(&format::align(s, align));
            }
        }
    }
    Ok(out)
}

fn value_kind_name(v: &Value) -> &'static str {
    match v {
        Value::Bool(_) => "bool",
        Value::Char(_) => "char",
        Value::Str(_) => "string",
        Value::Enum(..) => "an enum",
        Value::Tuple(_) => "a tuple",
        Value::Array(_) | Value::Slice(..) => "an array",
        _ => "this value",
    }
}

/// Whether an expression makes a new value (a call, a literal) rather than
/// reading a place. Only new values that nobody keeps are cleaned up after use.
fn is_fresh(e: &Expr) -> bool {
    match e {
        Expr::Call(..) | Expr::MethodCall { .. } | Expr::StructLit { .. } | Expr::Variant { .. } | Expr::Binary(..) | Expr::Match { .. } => true,
        // `f([own String::from("a")])`, `f((own String::from("a"), 1))`
        Expr::Array(_) | Expr::ArrayRepeat { .. } | Expr::Tuple(_) => true,
        Expr::Own(inner) => matches!(inner.0, Expr::Call(..) | Expr::MethodCall { .. }),
        _ => false,
    }
}

/// The place in the source of a closure value (see `closure_value`).
fn closure_key(v: &Value) -> Option<(usize, usize)> {
    let Value::Struct(name, _) = v else { return None };
    let (a, b) = name.strip_prefix("#closure:")?.split_once(':')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

/// Where a borrow really points (a borrow of a borrow leads to the data).
fn follow_ref(s: Slot, path: Vec<usize>) -> (Slot, Vec<usize>) {
    let inner = match at(&s.borrow(), &path) {
        Value::Ref(s2, p2) => Some((s2.clone(), p2.clone())),
        _ => None,
    };
    match inner {
        Some((s2, p2)) => follow_ref(s2, p2),
        None => (s, path),
    }
}

/// The name of the type of a built-in value, as an `impl ... for` names it.
/// `text` with the name `from` replaced by `to` where it stands as a whole word.
fn replace_word(text: &str, from: &str, to: &str) -> String {
    replace_words(text, |w| (w == from).then_some(to))
}

/// The type parameter `p` in `env`. The type for `sizeOf` (`size_param`) may be known
/// only under the plain name (`Self` of a trait, the types of a constant).
fn known_param(env: &HashMap<String, i128>, p: &str) -> Option<i128> {
    env.get(p).or_else(|| env.get(p.strip_suffix(SIZE_MARK)?)).copied()
}

/// `text` with the whole words for which `new` gives a text replaced by it.
fn replace_words<'t>(text: &str, new: impl Fn(&str) -> Option<&'t str>) -> String {
    let mut out = String::new();
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        out.push_str(new(word).unwrap_or(word));
        word.clear();
    };
    for c in text.chars() {
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            out.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

fn builtin_name(v: &Value) -> Option<Rc<str>> {
    Some(match v {
        Value::Int(_, t) | Value::UInt(_, t) | Value::Float(_, t) => Rc::from(t.to_string().as_str()),
        Value::Bool(_) => Rc::from("bool"),
        Value::Char(_) => Rc::from("char"),
        Value::Str(_) => Rc::from("string"),
        Value::Void => Rc::from("void"),
        _ => return None,
    })
}

impl Interpreter<'_> {
    /// The text functions of std::core (`textLen`, `textByte`, `textSlice`):
    /// byte lengths and indexes of UTF-8 text, checked at run time.
    /// The `Writer` functions of `std::fmt` (a `Writer` is a text being built).
    fn fmt_intrinsic(&mut self, name: &str, args: Vec<Value>, span: &Span) -> RResult<Value> {
        let mut args = args.into_iter();
        if matches!(name, "writerNew" | "writerOut" | "writerTo") {
            return Ok(Value::Str(String::new()));
        }
        if name == "writerKeeps" {
            return Ok(Value::Bool(true));
        }
        let out = args.next().expect("checker guarantees the writer");
        let text = |v: &Value| match deref(v.clone()) {
            Value::Str(t) => t,
            _ => String::new(),
        };
        match name {
            "writerPrint" | "writerPrintErr" => {
                let newline = matches!(args.next().map(deref), Some(Value::Bool(true)));
                let mut t = text(&out);
                if newline {
                    t.push('\n');
                }
                write_out(&t, name == "writerPrintErr" || GENERATING.load(std::sync::atomic::Ordering::Relaxed));
                Ok(Value::Void)
            }
            "writerText" => Ok(Value::Str(text(&out))),
            "writerLen" => Ok(Value::UInt(text(&out).len() as u128, Type::Usize)),
            "writerAlign" | "writeValue" => {
                let piece = if name == "writeValue" {
                    let mut v = deref(args.next().expect("checker guarantees the value"));
                    // A borrow `&T` is written as its value.
                    while matches!(v, Value::Ptr(_)) {
                        let (s, path) = self.ptr_target(v, span)?;
                        v = deref(Value::Ref(s, path));
                    }
                    let letter = index_value(deref(args.next().expect("letter"))) as u8;
                    let digits = index_value(deref(args.next().expect("digits")));
                    if letter == 0 {
                        Some(self.show(v, span)?.to_string())
                    } else {
                        let sp = crate::format::Spec { letter: letter as char, digits: (digits >= 0).then_some(digits as usize) };
                        let s = match &v {
                            Value::Int(n, t) => crate::format::format_int(&crate::format::IntVal { neg: *n < 0, mag: n.unsigned_abs(), bits: int_bits(*t) }, &sp),
                            Value::UInt(n, t) => crate::format::format_int(&crate::format::IntVal { neg: false, mag: *n, bits: int_bits(*t) }, &sp),
                            Value::Float(x, t) => {
                                crate::format::check_spec(&sp, crate::format::Kind::Float, t.name()).map_err(|m| runtime_error(span, m))?;
                                let x = if *t == Type::F32 { *x as f32 as f64 } else { *x };
                                crate::format::format_float(x, &sp)
                            }
                            _ => {
                                let m = crate::format::check_spec(&sp, crate::format::Kind::Other, value_kind_name(&v)).err().unwrap_or_default();
                                return Err(runtime_error(span, m));
                            }
                        };
                        Some(s)
                    }
                } else {
                    None
                };
                let Value::Ref(s, path) = out else { unreachable!("a `mut Writer` is lent") };
                let (s, path) = follow_ref(s, path);
                if let Value::Str(buf) = at_mut(&mut s.borrow_mut(), &path) {
                    match piece {
                        Some(p) => buf.push_str(&p),
                        None => {
                            let start = index_value(deref(args.next().expect("start"))) as usize;
                            let width = index_value(deref(args.next().expect("width"))) as i64;
                            let tail = buf.split_off(start.min(buf.len()));
                            buf.push_str(&crate::format::align(tail, width));
                        }
                    }
                }
                Ok(Value::Void)
            }
            _ => Err(runtime_error(span, format!("the interpreter has no `{name}`"))),
        }
    }

    fn text_intrinsic(&mut self, name: &str, args: Vec<Value>, span: &Span) -> RResult<Value> {
        if name == "textBytes" {
            let v = deref(self.as_text(args.into_iter().next().expect("checker guarantees the text"))?);
            let Value::Str(text) = v else { unreachable!("checker guarantees a string") };
            let items: Vec<Value> = text.bytes().map(|b| Value::UInt(b as u128, Type::U8)).collect();
            let n = items.len();
            return Ok(Value::Slice(slot(Value::Array(items)), Vec::new(), 0, n));
        }
        if name == "textFromBytes" {
            let v = args.into_iter().next().expect("checker guarantees the bytes");
            let (s, path, start, len) = self.value_window(v, span)?;
            let items = match at(&s.borrow(), &path) {
                Value::Array(items) => items[start..start + len].to_vec(),
                _ => unreachable!("checker guarantees an array"),
            };
            let bytes: Vec<u8> = items.into_iter().map(|b| index_value(deref(b)) as u8).collect();
            return Ok(Value::Str(String::from_utf8_lossy(&bytes).into_owned()));
        }
        let mut texts = Vec::new();
        for v in args {
            texts.push(deref(self.as_text(v)?));
        }
        let mut args = texts.into_iter();
        let Some(Value::Str(text)) = args.next() else { unreachable!("checker guarantees a string") };
        let len = text.len() as i128;
        let mut num = || index_value(args.next().expect("checker guarantees the arguments"));
        match name {
            "textLen" => Ok(Value::UInt(len as u128, Type::Usize)),
            "textByte" => {
                let i = num();
                if i < 0 || i >= len {
                    return Err(runtime_error(span, format!("index {i} is out of bounds: the text has {len} byte{}", if len == 1 { "" } else { "s" })));
                }
                Ok(Value::UInt(text.as_bytes()[i as usize] as u128, Type::U8))
            }
            _ => {
                let (a, b) = (num(), num());
                if a < 0 || b > len || a > b {
                    return Err(runtime_error(span, format!("text slice {a}..<{b} is out of bounds: the text has {len} byte{}", if len == 1 { "" } else { "s" })));
                }
                let (a, b) = (a as usize, b as usize);
                if let Some(bad) = [a, b].into_iter().find(|&k| !text.is_char_boundary(k)) {
                    return Err(runtime_error(span, format!("text slice {a}..<{b}: byte {bad} is inside a character, not on its start")));
                }
                Ok(Value::Str(text[a..b].to_string()))
            }
        }
    }
}

/// `addWithOverflow`, `subWithOverflow`, `mulWithOverflow` of std::core: the low
/// bits of the result and whether it did not fit.
fn with_overflow(name: &str, args: Vec<Value>, span: &Span) -> RResult<Value> {
    let mut args = args.into_iter().map(deref);
    let (r, bad) = match (args.next(), args.next()) {
        (Some(Value::Int(a, t)), Some(Value::Int(b, _))) => {
            let (r, o) = match name {
                "addWithOverflow" => a.overflowing_add(b),
                "subWithOverflow" => a.overflowing_sub(b),
                _ => a.overflowing_mul(b),
            };
            let cut = cast(Value::Int(r, Type::I128), t);
            let bad = o || !matches!(cut, Value::Int(c, _) if c == r);
            (cut, bad)
        }
        (Some(Value::UInt(a, t)), Some(Value::UInt(b, _))) => {
            let (r, o) = match name {
                "addWithOverflow" => a.overflowing_add(b),
                "subWithOverflow" => a.overflowing_sub(b),
                _ => a.overflowing_mul(b),
            };
            let cut = cast(Value::UInt(r, Type::U128), t);
            let bad = o || !matches!(cut, Value::UInt(c, _) if c == r);
            (cut, bad)
        }
        _ => return Err(runtime_error(span, format!("`{name}` works only on built-in integers, not on this value"))),
    };
    Ok(Value::Tuple(vec![r, Value::Bool(bad)]))
}

/// Number types (and `char`, `bool`) whose bits can be read as another such type.
fn scalar_bits_type(t: Type) -> bool {
    t.is_int() || t.is_float() || t == Type::Char || t == Type::Bool
}

/// The bits of `v` (stored as `real`) read as `shown` (same size).
fn reinterpret(v: &Value, real: Type, shown: Type, span: &Span) -> RResult<Value> {
    let size = real.byte_size().unwrap_or(16);
    let mask = if size >= 16 { u128::MAX } else { (1u128 << (size * 8)) - 1 };
    let bits = match v {
        Value::Int(i, _) => *i as u128,
        Value::UInt(u, _) => *u,
        Value::Char(c) => *c as u128,
        Value::Bool(b) => *b as u128,
        Value::Float(f, Type::F32) => (*f as f32).to_bits() as u128,
        Value::Float(f, _) => f.to_bits() as u128,
        _ => unreachable!("checker guarantees a number"),
    } & mask;
    Ok(match shown {
        Type::Char => match u32::try_from(bits).ok().and_then(char::from_u32) {
            Some(c) => Value::Char(c),
            None => {
                let mut d = runtime_error(span, format!("0x{bits:X} is not a valid `char`"));
                d.label(format!("the bits of a `{real}` read as `char`"));
                d.help("a `char` is a Unicode scalar value: 0 to 0x10FFFF without 0xD800 to 0xDFFF");
                return Err(d);
            }
        },
        Type::Bool => match bits {
            0 | 1 => Value::Bool(bits == 1),
            _ => {
                let mut d = runtime_error(span, format!("{bits} is not a valid `bool`"));
                d.label(format!("the bits of a `{real}` read as `bool`"));
                return Err(d);
            }
        },
        Type::F32 => Value::Float(f32::from_bits(bits as u32) as f64, Type::F32),
        Type::F64 => Value::Float(f64::from_bits(bits as u64), Type::F64),
        t if t.is_signed_int() => {
            let shift = 128 - size * 8;
            Value::Int(((bits << shift) as i128) >> shift, t)
        }
        t => Value::UInt(bits, t),
    })
}

/// The parts of `a,B<c,d>,e` split at the commas that are not inside `< >`.
fn split_top(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut cur = String::new();
    for c in text.chars() {
        match c {
            '<' | '[' | '(' => depth += 1,
            '>' | ']' | ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    out.push(cur);
    out
}

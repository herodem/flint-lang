//! Proves contracts and indexes when the program is compiled.
//!
//! A function with `req` / `ens`, and every function of the program it calls, is
//! walked through once with unknown values: a variable is a term for the solver, a condition
//! of an `if` is known inside it, `req` is known at the start. At every `a[i]` the solver is
//! asked whether `i < a.len` follows. What the walk does not understand is a new
//! unknown value, so it can only make a proof fail, never succeed.
//!
//! Only indexes, `req` and `ens` are proven. Overflow, division by zero, `unwrap` and
//! `panic` still stop the program at run time; after such a place the walk knows that
//! it did not happen.
//!
//! Numbers are whole numbers without a size here. `a + b` in code is known to fit
//! into its type (else the program stopped); in a contract nothing is said about it.

use crate::tables::{HashMap, HashSet};

use crate::ast::*;
use crate::checker::{changes_through, is_generic, Conditions, ExprTypes, Info};
use crate::error::Diag;
use crate::types::{self, Ty, Type};
use crate::solver::{Answer, Solver};

/// Rounds of guessing what stays true in a loop.
const LOOP_ROUNDS: usize = 12;
/// Variables compared with each other in one loop, at most.
const LOOP_VARS: usize = 8;
/// Conditions of contracts tried in one loop, at most.
const LOOP_CONDS: usize = 16;

/// A value: a term for the solver and its type. Numbers and `char` are `Int`, `bool` is
/// `Bool`, everything else `V`.
#[derive(Clone, Debug)]
struct Val {
    t: String,
    ty: Type,
}

fn sort(t: Type) -> &'static str {
    match t {
        t if t.is_int() || t == Type::Char => "Int",
        Type::Bool => "Bool",
        _ => "V",
    }
}

/// `&'a Player p;` keeps a borrow, but is used like the value.
fn plain(t: Type) -> Type {
    match t {
        Type::Borrow(id) => plain(types::borrow_info(id).0),
        t => t,
    }
}

/// What the variables hold on the way to one place in the code.
#[derive(Clone)]
struct State {
    vars: Vec<Val>,
    /// A `Bool` term: this place is reached.
    path: String,
}

impl State {
    fn dead(&self) -> bool {
        self.path == "false"
    }
}

/// One step into a place: `.x`, `[i]`.
#[derive(Clone)]
enum Step {
    Field(String),
    Elem(String),
    /// Through a call (`deref`, `index`): not followed.
    Opaque,
}

#[derive(Default)]
struct LoopCtx {
    breaks: Vec<State>,
    continues: Vec<State>,
}

struct Callee<'p> {
    func: &'p Func,
    receiver: Option<Mode>,
    has_body: bool,
}

/// Why a function has to be proven.
#[derive(Clone)]
enum Why {
    Contract(Span),
    CalledBy(String, Span),
}

/// A guess about a loop, true before it: the variables by their numbers.
#[derive(Clone)]
enum Guess<'p> {
    /// Not below / not above its value before the loop.
    AtLeast(usize, String),
    AtMost(usize, String),
    LessEq(usize, usize),
    /// `i <= a.len`
    InLen(usize, usize),
    /// The same term as before the loop: a length, a field.
    SameLen(usize, String),
    SameField(usize, String, String),
    /// A condition of a contract, with its names given by variables: `req` of a function
    /// the loop calls (`b.n <= 8` for `b.add(x)`), or of this one (`None`: the same name).
    Cond(&'p Spanned<Expr>, Vec<(String, Option<Spanned<Expr>>)>),
}

struct Prover<'p> {
    program: &'p Program,
    info: &'p Info,
    conditions: &'p HashMap<String, Conditions>,
    contract_types: &'p ExprTypes,
    fns: HashMap<String, Callee<'p>>,
    solver: Solver,
    counter: usize,

    st: State,
    scopes: Vec<HashMap<String, usize>>,
    loops: Vec<LoopCtx>,
    /// The values of the `match` expressions around the arm walked through.
    arm_values: Vec<Val>,
    dollars: Vec<String>,
    /// The function being proven, and its values at the start.
    name: String,
    entry: HashMap<String, Val>,
    /// It has to be proven (else only the `req` of the functions it calls is tried).
    strict: bool,
    /// The code of a lambda: `return` leaves the lambda.
    in_lambda: bool,
    /// Variables something else may change (a borrow for changing kept in a variable):
    /// their value is not known, only their length. `hidden`: not even that.
    shared: HashSet<String>,
    hidden: HashSet<String>,
    /// Variables of this function that change anywhere in it.
    changed: HashSet<String>,
    /// Inside a condition of a contract.
    in_cond: bool,
    /// Its indexes have to be proven too (where the function is declared).
    check_cond: bool,
    /// A try whether a guess about a loop holds: nothing is reported or kept.
    trial: usize,

    queue: Vec<(String, Why)>,
    errors: Vec<Diag>,
    /// Indexes and calls seen, and whether each time they were proven.
    indexes: HashMap<(usize, usize), bool>,
    calls: HashMap<(usize, usize), (String, bool)>,
}

fn key(s: &Span) -> (usize, usize) {
    (s.start, s.end)
}

fn short(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name)
}

/// The name of a function as the user knows it: `Counter::add`, `println`.
fn shown(name: &str) -> &str {
    if name.starts_with("std::") { short(name) } else { name }
}

/// Proves the program: fills `proven_calls` and `proven_indexes`, or gives the errors.
pub fn run(program: &Program, info: &mut Info) -> Result<(), Vec<Diag>> {
    let Some(contracts) = info.contracts.take() else { return Ok(()) };
    let result = {
        let mut p = Prover::new(program, info, &contracts.conditions, &contracts.types);
        p.all();
        p.finish()
    };
    info.contracts = Some(contracts);
    let (indexes, calls) = result?;
    info.proven_indexes = indexes;
    info.proven_calls = calls;
    Ok(())
}

/// Indexes, and calls with the name of the function.
type Proven = (HashSet<(usize, usize)>, HashMap<(usize, usize), String>);

impl<'p> Prover<'p> {
    fn new(program: &'p Program, info: &'p Info, conditions: &'p HashMap<String, Conditions>, contract_types: &'p ExprTypes) -> Self {
        let mut fns = HashMap::default();
        for f in &program.funcs {
            fns.insert(f.name.0.clone(), Callee { func: f, receiver: None, has_body: !f.c_abi && !f.intrinsic });
        }
        for i in &program.impls {
            for m in &i.methods {
                fns.insert(format!("{}::{}", i.target.0, m.func.name.0), Callee { func: &m.func, receiver: m.receiver.as_ref().map(|r| r.0), has_body: m.has_body });
            }
        }
        Prover {
            program,
            info,
            conditions,
            contract_types,
            fns,
            solver: Solver::new(),
            counter: 0,
            st: State { vars: Vec::new(), path: "true".into() },
            scopes: Vec::new(),
            loops: Vec::new(),
            arm_values: Vec::new(),
            dollars: Vec::new(),
            name: String::new(),
            entry: HashMap::default(),
            strict: false,
            in_lambda: false,
            shared: HashSet::default(),
            hidden: HashSet::default(),
            changed: HashSet::default(),
            in_cond: false,
            check_cond: false,
            trial: 0,
            queue: Vec::new(),
            errors: Vec::new(),
            indexes: HashMap::default(),
            calls: HashMap::default(),
        }
    }

    fn all(&mut self) {
        let mut names: Vec<String> = self.fns.keys().cloned().collect();
        names.sort_by_key(|n| self.fns[n].func.name.1.start);
        for n in &names {
            let f = self.fns[n].func;
            if let Some(at) = f.contracts.span.as_ref().filter(|_| f.trusted.is_none()) {
                self.queue.push((n.clone(), Why::Contract(at.clone())));
            }
        }
        // Functions with a contract, and the functions of the program they call.
        let mut done: HashSet<String> = HashSet::default();
        let mut i = 0;
        while i < self.queue.len() {
            let (n, why) = self.queue[i].clone();
            i += 1;
            if done.insert(n.clone()) {
                self.function(&n, Some(why));
            }
        }
        // Ordinary functions: only whether `req` holds where they call a function that has it.
        for n in names.iter().filter(|n| !done.contains(*n)) {
            let c = &self.fns[n];
            if c.has_body && self.calls_req(c.func) {
                self.function(n, None);
            }
        }
    }

    fn finish(mut self) -> Result<Proven, Vec<Diag>> {
        if self.solver.missing {
            let at = self.queue.first().and_then(|(_, w)| if let Why::Contract(s) = w { Some(s.clone()) } else { None }).unwrap_or(0..0);
            let mut d = Diag::new(at, "no solver was found: cvc5 or Z3 is needed to prove `req` and `ens`");
            d.help(match std::env::var("FLINT_SOLVER") {
                Ok(s) if !s.is_empty() => format!("FLINT_SOLVER is `{s}`, which does not run or is neither cvc5 nor Z3"),
                _ => "download cvc5 (github.com/cvc5/cvc5/releases) or Z3 (github.com/Z3Prover/z3/releases) and put the program next to `flint` or on PATH, or set FLINT_SOLVER to its path; programs without contracts do not need it".to_string(),
            });
            return Err(vec![d]);
        }
        if let Some(p) = self.solver.problem() {
            let mut d = Diag::new(0..0, format!("internal error: the proofs stopped: {p}"));
            d.help("this is a mistake in the compiler, not in the program");
            self.errors.insert(0, d);
        }
        if !self.errors.is_empty() {
            let mut seen = HashSet::default();
            self.errors.retain(|d| seen.insert((key(&d.span), d.msg.clone())));
            self.errors.sort_by_key(|d| d.span.start);
            return Err(self.errors);
        }
        let indexes = self.indexes.into_iter().filter(|x| x.1).map(|x| x.0).collect();
        let calls = self.calls.into_iter().filter(|x| x.1.1).map(|(at, (name, _))| (at, name)).collect();
        Ok((indexes, calls))
    }

    fn calls_req(&self, f: &Func) -> bool {
        let mut found = false;
        walk_block(&f.body, &mut |e| {
            found |= self.callee_of(e).is_some_and(|k| self.fns.get(&k).is_some_and(|c| !c.func.checks.is_empty()));
        }, &mut |_| {});
        found
    }

    // ----- terms ----------------------------------------------------------

    fn new_name(&mut self) -> String {
        self.counter += 1;
        format!("v{}", self.counter)
    }

    /// A new unknown value of a type.
    fn fresh(&mut self, ty: Type) -> Val {
        let ty = plain(ty);
        let t = self.new_name();
        self.solver.declare(&t, &format!("() {}", sort(ty)));
        let v = Val { t, ty };
        self.type_facts(&v);
        v
    }

    fn fresh_bool(&mut self) -> String {
        self.fresh(Type::Bool).t
    }

    /// A short name for a long term.
    fn short_term(&mut self, t: String, ty: Type) -> Val {
        if t.len() < 60 {
            return Val { t, ty };
        }
        let n = self.new_name();
        self.solver.declare(&n, &format!("() {}", sort(ty)));
        self.solver.say(&format!("(assert (= {n} {t}))"));
        Val { t: n, ty }
    }

    /// Known from here on, wherever this place is reached.
    fn assume(&mut self, c: &str) {
        if c != "true" && !self.st.dead() {
            let path = self.st.path.clone();
            self.solver.say(&format!("(assert (=> {path} {c}))"));
        }
    }

    /// What every value of the type has. (Only where it is reached: a value computed
    /// on a way not taken need not fit into its type.)
    fn type_facts(&mut self, v: &Val) {
        let t = &v.t;
        let fact = match v.ty {
            ty if ty.is_int() => in_range(t, ty),
            Type::Char => format!("(and (<= 0 {t}) (<= {t} 1114111))"),
            Type::Array(id) => {
                let n = self.array_len(id);
                format!("(= {} {n})", self.len_term(t))
            }
            Type::Slice(_) => {
                let l = self.len_term(t);
                in_range(&l, Type::Usize)
            }
            _ => return,
        };
        let fact = format!("(=> {} {fact})", self.st.path);
        if !self.st.dead() && self.solver.once(&fact) {
            self.solver.say(&format!("(assert {fact})"));
        }
    }

    fn array_len(&mut self, id: usize) -> String {
        let n = types::array_info(id).1;
        match types::len_param(n) {
            Some(c) => self.const_param(&types::const_param(c).0),
            None => n.to_string(),
        }
    }

    /// `N` of `<usize N>`: one unknown number in the whole function.
    fn const_param(&mut self, name: &str) -> String {
        let t = format!("|N:{name}|");
        self.solver.declare(&t, "() Int");
        t
    }

    fn len_term(&mut self, v: &str) -> String {
        format!("(len {v})")
    }

    /// The elements of an array as a function of the index.
    fn elems(&self, v: &str, elem: Type) -> String {
        format!("(el{} {v})", sort(elem))
    }

    fn path_and(&mut self, c: &str) -> String {
        match c {
            "true" => return self.st.path.clone(),
            "false" => return "false".to_string(),
            _ if self.st.dead() => return "false".to_string(),
            _ => {}
        }
        let n = self.new_name();
        self.solver.declare(&n, "() Bool");
        self.solver.say(&format!("(assert (= {n} (and {} {c})))", self.st.path));
        n
    }

    /// Whether `c` holds whenever this place is reached.
    fn ask(&mut self, c: &str, values: &[String]) -> Answer {
        if c == "true" || self.st.dead() {
            return Answer::Proven;
        }
        self.solver.push();
        let path = self.st.path.clone();
        self.solver.say(&format!("(assert {path})"));
        self.solver.say(&format!("(assert (not {c}))"));
        let a = self.solver.check(values);
        self.solver.pop();
        a
    }

    fn proven(&mut self, c: &str) -> bool {
        self.ask(c, &[]) == Answer::Proven
    }

    // ----- joining ways ---------------------------------------------------

    /// The state after one or the other; only the first `n` variables go on.
    fn join(&mut self, a: State, b: State, n: usize) -> State {
        let (mut a, mut b) = (a, b);
        a.vars.truncate(n);
        b.vars.truncate(n);
        if a.dead() {
            return b;
        }
        if b.dead() {
            return a;
        }
        let path = self.new_name();
        self.solver.declare(&path, "() Bool");
        self.solver.say(&format!("(assert (= {path} (or {} {})))", a.path, b.path));
        let mut vars = Vec::with_capacity(n);
        for (x, y) in a.vars.iter().zip(&b.vars) {
            if x.t == y.t {
                vars.push(x.clone());
                continue;
            }
            // (A type can be better known on one side: `i32[]` and `i32[3]`.)
            let ty = if x.ty == y.ty { x.ty } else if sort(x.ty) == sort(y.ty) { widest(x.ty, y.ty) } else { Type::Unknown };
            let t = self.new_name();
            self.solver.declare(&t, &format!("() {}", sort(ty)));
            if sort(x.ty) == sort(ty) && sort(y.ty) == sort(ty) {
                self.solver.say(&format!("(assert (=> {} (= {t} {})))", a.path, x.t));
                self.solver.say(&format!("(assert (=> {} (= {t} {})))", b.path, y.t));
            }
            vars.push(Val { t, ty });
        }
        State { vars, path }
    }

    fn join_all(&mut self, states: Vec<State>, n: usize) -> State {
        let mut all = states.into_iter();
        let Some(mut s) = all.next() else {
            let mut vars = self.st.vars.clone();
            vars.truncate(n);
            return State { vars, path: "false".into() };
        };
        s.vars.truncate(n);
        for x in all {
            s = self.join(s, x, n);
        }
        s
    }

    // ----- variables ------------------------------------------------------

    fn find(&self, name: &str) -> Option<usize> {
        self.scopes.iter().rev().find_map(|s| s.get(name).copied())
    }

    fn declare(&mut self, name: &str, v: Val) -> usize {
        let id = self.st.vars.len();
        self.st.vars.push(v);
        if name != "_" {
            self.scopes.last_mut().unwrap().insert(name.to_string(), id);
        }
        id
    }

    /// Declares a variable; its written type wins over the type of its value.
    fn declare_as(&mut self, name: &Spanned<String>, v: Val) {
        let v = match self.var_type(&name.1) {
            Some(t) => self.fit(v, t),
            None => v,
        };
        self.declare(&name.0, v);
    }

    fn var_type(&self, at: &Span) -> Option<Type> {
        let t = if self.in_cond { self.contract_types.vars.get(&key(at)) } else { self.info.types.vars.get(&key(at)) };
        t.map(|t| plain(t.base)).filter(|t| *t != Type::Unknown)
    }

    fn fit(&mut self, v: Val, ty: Type) -> Val {
        let ty = plain(ty);
        if ty == Type::Unknown || v.ty == ty {
            v
        } else if sort(v.ty) == sort(ty) {
            if sort(ty) == "V" && v.ty != Type::Unknown && !matches!((v.ty, ty), (Type::Array(_), Type::Slice(_)) | (Type::Slice(_), Type::Slice(_)) | (Type::Array(_), Type::Array(_))) && std::mem::discriminant(&v.ty) != std::mem::discriminant(&ty) {
                return self.fresh(ty);
            }
            let v = Val { t: v.t, ty };
            self.type_facts(&v);
            v
        } else {
            self.fresh(ty)
        }
    }

    fn read_var(&mut self, id: usize, name: &str) -> Val {
        let v = self.st.vars[id].clone();
        if self.in_cond && self.contract_env() {
            return v;
        }
        if self.hidden.contains(name) {
            return self.fresh(v.ty);
        }
        if self.shared.contains(name) {
            return self.changed_value(&v);
        }
        v
    }

    /// Conditions have variables of their own (the parameters), never shared.
    fn contract_env(&self) -> bool {
        true
    }

    /// The value after something changed it: the length of an array or a slice stays.
    fn changed_value(&mut self, v: &Val) -> Val {
        let n = self.fresh(v.ty);
        if matches!(v.ty, Type::Slice(_) | Type::Array(_)) {
            let c = format!("(= {} {})", self.len_term(&n.t), self.len_term(&v.t));
            self.assume(&c);
        }
        n
    }

    fn types(&self) -> &'p ExprTypes {
        if self.in_cond { self.contract_types } else { &self.info.types }
    }

    fn type_of(&self, e: &Spanned<Expr>) -> Type {
        let t = self.types().of(e).map(|t| plain(t.base)).unwrap_or(Type::Unknown);
        // (In a contract `T` and `N` are those of its function, not of this one.)
        if self.in_cond && is_generic(t) { Type::Unknown } else { t }
    }

    // ----- fields and elements --------------------------------------------

    /// The fields of a struct with their types; `None` for a union.
    fn fields(&self, id: usize) -> Option<Vec<(String, Type)>> {
        if types::is_union(id) {
            return None;
        }
        let template = types::instance_of(id).map(|i| i.0).unwrap_or(id);
        let name = types::struct_name(template);
        let d = self.program.structs.iter().find(|s| s.name.0 == name)?;
        let tys = types::struct_fields(id);
        (tys.len() == d.fields.len()).then(|| d.fields.iter().zip(tys).map(|(f, t)| (f.name.0.clone(), plain(t))).collect())
    }

    fn parts(&self, t: Type) -> Option<Vec<(String, Type)>> {
        match t {
            Type::Struct(id) => self.fields(id),
            Type::Tuple(id) => Some(types::tuple_elems(id).into_iter().enumerate().map(|(i, t)| (i.to_string(), plain(t))).collect()),
            Type::Ref(id) => Some(vec![("*".into(), plain(types::ref_info(id).0))]),
            _ => None,
        }
    }

    fn field_term(&mut self, v: &str, field: &str, ty: Type) -> String {
        let f = format!("|f:{field}:{}|", sort(ty));
        self.solver.declare(&f, &format!("(V) {}", sort(ty)));
        format!("({f} {v})")
    }

    fn field(&mut self, v: &Val, field: &str) -> Option<Val> {
        if field == "len" && matches!(v.ty, Type::Array(_) | Type::Slice(_)) {
            self.type_facts(v);
            return Some(Val { t: self.len_term(&v.t), ty: Type::Usize });
        }
        let ty = self.parts(v.ty)?.into_iter().find(|(n, _)| n == field)?.1;
        if types::has_impl(v.ty, "std::core::InnerMut") {
            // It can change behind a borrow for reading, at any time.
            return Some(self.fresh(ty));
        }
        let t = self.field_term(&v.t, field, ty);
        let r = self.short_term(t, ty);
        self.type_facts(&r);
        Some(r)
    }

    fn elem(&mut self, v: &Val, i: &str) -> Val {
        let ty = plain(v.ty.elem().unwrap_or(Type::Unknown));
        let t = format!("(select {} {i})", self.elems(&v.t, ty));
        let r = self.short_term(t, ty);
        self.type_facts(&r);
        r
    }

    fn step(&mut self, v: &Val, s: &Step, ty: Type) -> Val {
        match s {
            Step::Field(f) => match self.field(v, f) {
                Some(r) => r,
                None => self.fresh(ty),
            },
            Step::Elem(i) if v.ty.elem().is_some() => self.elem(v, &i.clone()),
            _ => self.fresh(ty),
        }
    }

    /// `v` with the place `steps` inside it changed to `new`.
    fn with(&mut self, v: &Val, steps: &[Step], new: Val) -> Val {
        let Some(s) = steps.first() else {
            return self.fit(new, v.ty);
        };
        match s {
            Step::Field(f) => {
                let Some(parts) = self.parts(v.ty).filter(|p| p.iter().any(|x| x.0 == *f)) else {
                    return self.fresh(v.ty);
                };
                let old = self.field(v, f).unwrap();
                let inner = self.with(&old, &steps[1..], new);
                let r = self.fresh(v.ty);
                for (n, ty) in parts {
                    let a = self.field_term(&r.t, &n, ty);
                    let b = if n == *f { inner.t.clone() } else { self.field_term(&v.t, &n, ty) };
                    self.assume(&format!("(= {a} {b})"));
                }
                r
            }
            Step::Elem(i) if v.ty.elem().is_some() => {
                let i = i.clone();
                let old = self.elem(v, &i);
                let inner = self.with(&old, &steps[1..], new);
                let r = self.changed_value(v);
                let (a, b) = (self.elems(&r.t, old.ty), self.elems(&v.t, old.ty));
                self.assume(&format!("(= {a} (store {b} {i} {}))", inner.t));
                r
            }
            _ => self.changed_value(v),
        }
    }

    /// The steps of a place; its indexes are proven and evaluated once.
    fn place(&mut self, p: &Place) -> (Option<usize>, Vec<Step>, Val) {
        let root = (Expr::Var(p.root.0.clone()), p.root.1.clone());
        let id = self.find(&p.root.0);
        let mut v = self.eval(&root);
        let mut steps = Vec::new();
        for s in &p.path {
            let step = match s {
                Seg::Field(f) => self.field_step(&v, f),
                Seg::Index(i, at) => self.index_step(&v, i, at),
            };
            v = self.step(&v, &step, Type::Unknown);
            steps.push(step);
        }
        (id, steps, v)
    }

    fn field_step(&mut self, v: &Val, f: &Spanned<String>) -> Step {
        let info = self.info;
        if !self.in_cond && info.derefs.get(&key(&f.1)).is_some_and(|d| !d.is_empty()) {
            self.hidden_call(v.ty, "deref", &f.1);
            return Step::Opaque;
        }
        Step::Field(f.0.clone())
    }

    /// `v[index]`: the index has to be in range.
    fn index_step(&mut self, v: &Val, index: &Spanned<Expr>, whole: &Span) -> Step {
        if v.ty.elem().is_none() {
            if let Some(m) = self.info.index_calls.get(&key(&index.1)).filter(|_| !self.in_cond).cloned() {
                self.eval(index);
                self.hidden_call(v.ty, &m, whole);
                return Step::Opaque;
            }
            let i = self.eval_dollar(index, None);
            if !matches!(v.ty, Type::Unknown) || !self.in_cond {
                self.hidden_call(v.ty, "deref", whole);
            }
            self.in_range(&i.t, None, index, v.ty);
            return Step::Opaque;
        }
        self.type_facts(v);
        let len = self.len_term(&v.t);
        let i = self.eval_dollar(index, Some(&len));
        self.in_range(&i.t, Some(&len), index, v.ty);
        Step::Elem(i.t)
    }

    /// Evaluates an index: `$` is the last element, as the program computes it
    /// (a very big number when there is none).
    fn eval_dollar(&mut self, e: &Spanned<Expr>, len: Option<&str>) -> Val {
        let last = match len {
            Some(l) => format!("(ite (> {l} 0) (- {l} 1) {})", u64::MAX),
            None => self.fresh(Type::Usize).t,
        };
        self.dollars.push(last);
        let v = self.eval(e);
        self.dollars.pop();
        if sort(v.ty) == "Int" { v } else { self.fresh(Type::Usize) }
    }

    /// `index < len` at an index in the code.
    fn in_range(&mut self, i: &str, len: Option<&str>, index: &Spanned<Expr>, ty: Type) {
        let goal = len.map(|len| format!("(and (<= 0 {i}) (< {i} {len}))"));
        if self.asks_index() {
            let answer = match (&goal, len) {
                (Some(g), Some(len)) => self.ask(&g.clone(), &[i.to_string(), len.to_string()]),
                _ => Answer::Unknown,
            };
            self.note_index(&index.1, answer == Answer::Proven);
            if answer != Answer::Proven {
                let text = expr_text(&index.0).map(|t| format!("`{t}`")).unwrap_or("the index".into());
                let mut d = Diag::new(index.1.clone(), format!("cannot prove that {text} is in range"));
                match (&answer, len) {
                    (_, None) => {
                        d.label(format!("the length of `{ty}` is not known here"));
                        d.help("borrow its elements first and use them: `T[] s = list;`, then `s.len` and `s[i]`");
                    }
                    (Answer::No(v), _) => {
                        d.label(match v.as_slice() {
                            [Some(i), Some(l)] => format!("it can be {i} when the length is {l}"),
                            _ => "it may be out of range".into(),
                        });
                        self.index_help(&mut d, index);
                    }
                    _ => {
                        d.label("too complicated for the proof");
                        self.index_help(&mut d, index);
                    }
                }
                self.report(d);
            }
        }
        if let Some(g) = goal.filter(|_| !self.in_cond || self.check_cond) {
            self.assume(&g);
        }
    }

    fn index_help(&self, d: &mut Diag, index: &Spanned<Expr>) {
        let i = expr_text(&index.0).unwrap_or("i".into());
        if self.in_cond {
            d.help(format!("say it in a condition before this one, e.g. `{i} < a.len`"));
        } else {
            d.help(format!("ask the caller for it (`req {i} < a.len`), or check it first: `if ({i} < a.len) {{ ... }}`"));
        }
    }

    fn asks_index(&self) -> bool {
        self.strict && self.trial == 0 && (!self.in_cond || self.check_cond)
    }

    fn note_index(&mut self, at: &Span, ok: bool) {
        // (The conditions are also checked at run time, where nothing is known.)
        if !self.in_cond {
            *self.indexes.entry(key(at)).or_insert(true) &= ok;
        }
    }

    /// Adds an error, with the reason why this function has to be proven.
    fn report(&mut self, mut d: Diag) {
        if self.trial > 0 {
            return;
        }
        let name = shown(&self.name).to_string();
        match self.queue.iter().find(|q| q.0 == self.name).map(|q| q.1.clone()) {
            Some(Why::Contract(at)) if !self.in_cond => {
                d.note(at, format!("`{name}` has a contract, so its body must be proven"));
            }
            Some(Why::CalledBy(by, at)) => {
                d.note(at, format!("`{name}` must be proven, because `{}` is proven and calls it", shown(&by)));
            }
            _ => {}
        }
        self.errors.push(d);
    }

    // ----- expressions ----------------------------------------------------

    fn eval_type(&mut self, e: &Spanned<Expr>, ty: Type) -> Val {
        let v = self.eval(e);
        if v.ty == Type::Unknown && ty != Type::Unknown { self.fit(v, ty) } else { v }
    }

    fn eval_all(&mut self, es: &[Spanned<Expr>]) -> Vec<Val> {
        es.iter().map(|e| self.eval(e)).collect()
    }

    /// The value of an expression that is not followed: what is in it is.
    fn unknown(&mut self, e: &Spanned<Expr>) -> Val {
        for c in children(&e.0) {
            self.eval(c);
        }
        let t = self.type_of(e);
        self.fresh(t)
    }

    /// A number computed in code fits into its type, else the program stopped.
    fn fits(&mut self, t: String, ty: Type) -> Val {
        let v = self.short_term(t, ty);
        if !self.in_cond {
            let c = in_range(&v.t, ty);
            self.assume(&c);
        }
        v
    }

    fn eval(&mut self, e: &Spanned<Expr>) -> Val {
        match &e.0 {
            Expr::Int(text) => {
                let ty = self.type_of(e);
                let ty = if ty.is_int() { ty } else { Type::I32 };
                match types::parse_int_literal(text) {
                    Some(n) => Val { t: n.to_string(), ty },
                    None => self.fresh(ty),
                }
            }
            Expr::Bool(b) => Val { t: b.to_string(), ty: Type::Bool },
            Expr::Char(c) => Val { t: (*c as u32).to_string(), ty: Type::Char },
            Expr::Dollar => match self.dollars.last() {
                Some(t) => Val { t: t.clone(), ty: Type::Usize },
                None => self.fresh(Type::Usize),
            },
            Expr::Var(n) => self.eval_var(e, n),
            Expr::Own(x) | Expr::MutOf(x) => {
                let t = self.type_of(e);
                self.eval_type(x, t)
            }
            Expr::MutRef(p) => {
                let (id, steps, v) = self.place(p);
                // (Kept somewhere: `shared` knows the variable. Lent to a call: `call` writes it.)
                let _ = (id, steps);
                v
            }
            Expr::Unary(op, x) => {
                let v = self.eval(x);
                match (op, v.ty) {
                    (UnOp::Not, Type::Bool) => Val { t: not(&v.t), ty: Type::Bool },
                    (UnOp::Not, t) if t.is_signed_int() => self.short_term(format!("(- (- {}) 1)", v.t), t),
                    (UnOp::Not, t) if t.is_unsigned_int() => self.short_term(format!("(- {} {})", t.unsigned_max(), v.t), t),
                    (UnOp::Neg, t) if t.is_int() => self.fits(format!("(- {})", v.t), t),
                    _ => {
                        let t = self.type_of(e);
                        self.fresh(t)
                    }
                }
            }
            Expr::Binary(a, op, b) => self.binary(e, a, *op, b),
            Expr::Ternary(c, a, b) => {
                let c = self.eval_bool(c);
                let (x, y) = self.either(&c, |p| p.eval(a), |p| p.eval(b));
                self.choose(&c, x, y)
            }
            Expr::Match { value, arms } => {
                let t = self.type_of(e);
                let r = self.fresh(t);
                self.arm_values.push(r.clone());
                self.run_match(value, arms);
                self.arm_values.pop();
                r
            }
            Expr::Cast { ty, inner } => {
                let v = self.eval(inner);
                match Type::from_name(&ty.0) {
                    Some(to) => self.cast(v, to),
                    None => {
                        let t = self.type_of(e);
                        self.fresh(t)
                    }
                }
            }
            Expr::Field { base, field } => {
                let v = self.eval(base);
                let s = self.field_step(&v, field);
                let t = self.type_of(e);
                let r = self.step(&v, &s, t);
                self.fit(r, t)
            }
            Expr::Index { base, index } => {
                let v = self.eval(base);
                let s = self.index_step(&v, index, &e.1);
                let t = self.type_of(e);
                let r = self.step(&v, &s, t);
                self.fit(r, t)
            }
            Expr::Slice { base, lo, hi, inclusive, .. } => self.slice(e, base, lo, hi, *inclusive),
            Expr::Deref(x) => {
                let v = self.eval(x);
                let t = self.type_of(e);
                match v.ty {
                    Type::Ref(_) => self.field(&v, "*").unwrap(),
                    Type::Struct(_) | Type::Param(_) => {
                        self.hidden_call(v.ty, "deref", &e.1);
                        self.fresh(t)
                    }
                    _ => self.fresh(t),
                }
            }
            Expr::AddrOf { inner, .. } => {
                let v = self.eval(inner);
                let t = self.type_of(e);
                match t {
                    Type::Ref(id) if sort(types::ref_info(id).0) == sort(v.ty) => {
                        let r = self.fresh(t);
                        let f = self.field_term(&r.t, "*", plain(types::ref_info(id).0));
                        self.assume(&format!("(= {f} {})", v.t));
                        r
                    }
                    // `&a` of a slice is the slice.
                    Type::Slice(_) if v.ty.elem().is_some() => Val { t: v.t, ty: t },
                    _ => self.fresh(t),
                }
            }
            Expr::IncDec { place, increment, .. } => {
                let (id, steps, old) = self.place(place);
                if !old.ty.is_int() {
                    self.write(id, &place.root.0, &steps, None);
                    let t = self.type_of(e);
                    return self.fresh(t);
                }
                let new = self.fits(format!("({} {} 1)", if *increment { "+" } else { "-" }, old.t), old.ty);
                self.write(id, &place.root.0, &steps, Some(new.clone()));
                if let Expr::IncDec { prefix: true, .. } = &e.0 { new } else { old }
            }
            Expr::DerefIncDec { target, .. } => {
                let v = self.eval(target);
                self.write_behind(target, None);
                self.fresh(v.ty)
            }
            Expr::Tuple(xs) => {
                let vals = self.eval_all(xs);
                let t = self.type_of(e);
                let r = self.fresh(t);
                if let Some(parts) = self.parts(t).filter(|p| p.len() == vals.len()) {
                    for ((n, ty), v) in parts.into_iter().zip(vals) {
                        self.set_part(&r, &n, ty, v);
                    }
                }
                r
            }
            Expr::StructLit { fields, .. } => {
                let vals: Vec<(String, Val)> = fields.iter().map(|(n, v)| (n.0.clone(), self.eval(v))).collect();
                let t = self.type_of(e);
                let r = self.fresh(t);
                let parts = self.parts(t).unwrap_or_default();
                for (n, v) in vals {
                    if let Some((_, ty)) = parts.iter().find(|p| p.0 == n) {
                        self.set_part(&r, &n, *ty, v);
                    }
                }
                r
            }
            Expr::Bytes(b) => {
                let t = self.type_of(e);
                let r = self.fresh(t);
                self.assume(&format!("(= (len {}) {})", r.t, b.len()));
                r
            }
            Expr::Array(xs) => {
                let vals = self.eval_all(xs);
                let t = self.type_of(e);
                let r = self.fresh(t);
                self.assume(&format!("(= (len {}) {})", r.t, vals.len()));
                if let Some(el) = t.elem().map(plain) {
                    for (i, v) in vals.into_iter().take(64).enumerate().filter(|(_, v)| sort(v.ty) == sort(el)) {
                        let c = format!("(= (select {} {i}) {})", self.elems(&r.t, el), v.t);
                        self.assume(&c);
                    }
                }
                r
            }
            Expr::ArrayRepeat { value, counts } => {
                let v = self.eval(value);
                let t = self.type_of(e);
                let r = self.fresh(t);
                if let (Some(el), [_]) = (t.elem().map(plain), counts.as_slice()) {
                    if sort(el) == sort(v.ty) {
                        let c = format!("(= {} ((as const (Array Int {})) {}))", self.elems(&r.t, el), sort(el), v.t);
                        self.assume(&c);
                    }
                }
                r
            }
            Expr::Call(callee, args) => self.eval_call(e, callee, args),
            Expr::MethodCall { recv, method, args, path, .. } => self.eval_method(e, recv, method, args, *path),
            Expr::Variant { args: VariantArgs::Tuple(args, _), .. } => {
                match self.callee_of(e) {
                    Some(k) => self.call(e, Some(k), None, args),
                    None => self.unknown(e),
                }
            }
            Expr::Lambda(f) => {
                self.lambda(f);
                let t = self.type_of(e);
                self.fresh(t)
            }
            Expr::Try(x) => {
                self.eval(x);
                // An `Err` leaves the function here.
                let before = self.st.clone();
                let c = self.fresh_bool();
                self.st.path = self.path_and(&c);
                self.leave(None, &e.1);
                self.st = before;
                self.st.path = self.path_and(&not(&c));
                let t = self.type_of(e);
                self.fresh(t)
            }
            _ => self.unknown(e),
        }
    }

    fn set_part(&mut self, r: &Val, name: &str, ty: Type, v: Val) {
        if sort(ty) == sort(v.ty) {
            let f = self.field_term(&r.t, name, ty);
            self.assume(&format!("(= {f} {})", v.t));
        }
    }

    fn eval_bool(&mut self, e: &Spanned<Expr>) -> String {
        let v = self.eval(e);
        if v.ty == Type::Bool { v.t } else { self.fresh_bool() }
    }

    fn eval_var(&mut self, e: &Spanned<Expr>, n: &str) -> Val {
        if let Some(id) = self.find(n) {
            return self.read_var(id, n);
        }
        if let Some((name, ty)) = self.info.const_uses.get(&key(&e.1)).filter(|_| !self.in_cond) {
            let v = Val { t: self.const_param(name), ty: *ty };
            self.type_facts(&v);
            return v;
        }
        let ty = self.type_of(e);
        if let Some(g) = self.program.globals.iter().find(|g| g.name.0 == n) {
            if g.kind == GlobalKind::Mut {
                return self.fresh(ty);
            }
            if let Some(v) = g.value.as_ref().and_then(|v| self.constant(v, 0)).filter(|_| ty.is_int()) {
                return Val { t: number(v), ty };
            }
            // One value in the whole program.
            let t = format!("|g:{n}|");
            self.solver.declare(&t, &format!("() {}", sort(ty)));
            let v = Val { t, ty };
            self.type_facts(&v);
            return v;
        }
        if ty.is_int() && self.is_const_param(n) {
            // (`N` in a contract.)
            let v = Val { t: self.const_param(n), ty };
            self.type_facts(&v);
            return v;
        }
        self.fresh(ty)
    }

    fn is_const_param(&self, n: &str) -> bool {
        let of = |g: &[GenericParam]| g.iter().any(|g| g.const_ty.is_some() && g.name.0 == n);
        self.fns.get(&self.name).is_some_and(|c| of(&c.func.generics))
            || self.program.impls.iter().any(|i| of(&i.generics) && self.name.strip_prefix(i.target.0.as_str()).is_some_and(|r| r.starts_with("::")))
    }

    /// The value of a `const` written with numbers and other constants.
    fn constant(&self, e: &Spanned<Expr>, depth: usize) -> Option<i128> {
        match &e.0 {
            Expr::Var(n) if depth < 32 => {
                let g = self.program.globals.iter().find(|g| g.name.0 == *n && g.kind != GlobalKind::Mut)?;
                self.constant(g.value.as_ref()?, depth + 1)
            }
            Expr::Binary(a, op, b) => {
                let (a, b) = (self.constant(a, depth + 1)?, self.constant(b, depth + 1)?);
                match op {
                    BinOp::Add => a.checked_add(b),
                    BinOp::Sub => a.checked_sub(b),
                    BinOp::Mul => a.checked_mul(b),
                    BinOp::Div => a.checked_div(b),
                    _ => None,
                }
            }
            // (`!x` depends on the type, a cast may change the number.)
            Expr::Int(_) => const_int(&e.0),
            Expr::Unary(UnOp::Neg, x) => self.constant(x, depth + 1)?.checked_neg(),
            _ => None,
        }
    }

    /// Goes both ways and joins them; gives the value of each.
    fn either<A, B>(&mut self, c: &str, yes: impl FnOnce(&mut Self) -> A, no: impl FnOnce(&mut Self) -> B) -> (A, B) {
        let n = self.st.vars.len();
        let start = self.st.clone();
        let on = self.path_and(c);
        let off = self.path_and(&not(c));
        self.st.path = on;
        let a = yes(self);
        let after = std::mem::replace(&mut self.st, State { path: off, ..start });
        let b = no(self);
        let other = self.st.clone();
        self.st = self.join(after, other, n);
        (a, b)
    }

    fn choose(&mut self, c: &str, x: Val, y: Val) -> Val {
        if sort(x.ty) != sort(y.ty) {
            return self.fresh(x.ty);
        }
        let ty = if x.ty == y.ty { x.ty } else { widest(x.ty, y.ty) };
        self.short_term(format!("(ite {c} {} {})", x.t, y.t), ty)
    }

    fn binary(&mut self, e: &Spanned<Expr>, a: &Spanned<Expr>, op: BinOp, b: &Spanned<Expr>) -> Val {
        if matches!(op, BinOp::And | BinOp::Or) {
            let x = self.eval_bool(a);
            let go = if op == BinOp::And { x.clone() } else { not(&x) };
            let (y, _) = self.either(&go, |p| p.eval_bool(b), |_| ());
            let t = format!("({} {x} {y})", if op == BinOp::And { "and" } else { "or" });
            return self.short_term(t, Type::Bool);
        }
        let (x, y) = (self.eval(a), self.eval(b));
        let ty = x.ty;
        let (p, q) = (x.t.clone(), y.t.clone());
        let compared = |s: &str| format!("({s} {p} {q})");
        if sort(ty) == "Int" && sort(y.ty) == "Int" {
            let t = match op {
                BinOp::Eq => compared("="),
                BinOp::Ne => not(&compared("=")),
                BinOp::Lt => compared("<"),
                BinOp::Le => compared("<="),
                BinOp::Gt => compared(">"),
                BinOp::Ge => compared(">="),
                _ => return self.arithmetic(op, x, y),
            };
            return self.short_term(t, Type::Bool);
        }
        if ty == Type::Bool && y.ty == Type::Bool {
            let t = match op {
                BinOp::Eq => compared("="),
                BinOp::Ne | BinOp::BitXor => compared("xor"),
                BinOp::BitAnd => compared("and"),
                BinOp::BitOr => compared("or"),
                _ => return self.fresh(Type::Bool),
            };
            return self.short_term(t, Type::Bool);
        }
        match op {
            BinOp::Eq | BinOp::Ne => self.hidden_calls_in(ty, "equals", &e.1),
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => self.hidden_calls_in(ty, "compare", &e.1),
            _ => {}
        }
        let t = self.type_of(e);
        self.fresh(t)
    }

    fn arithmetic(&mut self, op: BinOp, x: Val, y: Val) -> Val {
        let ty = x.ty;
        let (a, b) = (&x.t, &y.t);
        let zero = |c: &str| format!("(<= 0 {c})");
        match op {
            BinOp::Add => self.fits(format!("(+ {a} {b})"), ty),
            BinOp::Sub => self.fits(format!("(- {a} {b})"), ty),
            BinOp::Mul => self.fits(format!("(* {a} {b})"), ty),
            BinOp::Div | BinOp::Rem => {
                if !self.in_cond {
                    let c = not(&format!("(= {b} 0)"));
                    self.assume(&c);
                }
                // The solver rounds down for a positive divisor, Flint towards zero.
                let f = if op == BinOp::Div { "div" } else { "mod" };
                let t = if ty.is_unsigned_int() { format!("({f} {a} {b})") } else { format!("(ite {} ({f} {a} {b}) (- ({f} (- {a}) {b})))", zero(a)) };
                self.fits(t, ty)
            }
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => {
                let f = format!("|bits{}|", op.symbol().replace('|', "or"));
                self.solver.declare(&f, "(Int Int) Int");
                let r = self.short_term(format!("({f} {a} {b})"), ty);
                let r_ = &r.t;
                let both = format!("(and {} {})", zero(a), zero(b));
                let fact = match op {
                    BinOp::BitAnd => format!("(=> {both} (and (<= 0 {r_}) (<= {r_} {a}) (<= {r_} {b})))"),
                    BinOp::BitOr => format!("(=> {both} (and (>= {r_} {a}) (>= {r_} {b}) (<= {r_} (+ {a} {b}))))"),
                    _ => format!("(=> {both} (and (<= 0 {r_}) (<= {r_} (+ {a} {b}))))"),
                };
                if !self.in_cond {
                    self.type_facts(&r);
                    self.assume(&fact);
                }
                r
            }
            BinOp::Shr if b.parse::<u32>().is_ok_and(|n| n < 64) => {
                let n = 1u128 << b.parse::<u32>().unwrap();
                self.fits(format!("(div {a} {n})"), ty)
            }
            // The bits above the type are lost.
            _ => self.fresh(ty),
        }
    }

    fn cast(&mut self, v: Val, to: Type) -> Val {
        if v.ty == to {
            return v;
        }
        let t = &v.t;
        if v.ty == Type::Bool && to.is_int() {
            return self.short_term(format!("(ite {t} 1 0)"), to);
        }
        if sort(v.ty) != "Int" || !to.is_int() {
            return self.fresh(to);
        }
        let (lo, hi) = bounds(to);
        // Whole numbers without a size: 2^bits.
        let size = format!("(+ (- {hi} {lo}) 1)");
        let wrapped = format!("(+ (mod (- {t} {lo}) {size}) {lo})");
        self.short_term(format!("(ite {} {t} {wrapped})", in_range(t, to)), to)
    }

    fn slice(&mut self, e: &Spanned<Expr>, base: &Spanned<Expr>, lo: &Spanned<Expr>, hi: &Spanned<Expr>, inclusive: bool) -> Val {
        let v = self.eval(base);
        let len = v.ty.elem().map(|_| {
            self.type_facts(&v);
            format!("(len {})", v.t)
        });
        let pointer = matches!(v.ty, Type::Ptr(_));
        let l = self.eval_dollar(lo, len.as_deref());
        let h = self.eval_dollar(hi, len.as_deref());
        // As the program computes it: one after the biggest number is 0.
        let end = if inclusive { format!("(ite (= {0} {1}) 0 (+ {0} 1))", h.t, u64::MAX) } else { h.t.clone() };
        let end = self.short_term(end, Type::Usize).t;
        let goal = len.as_ref().map(|n| format!("(and (<= 0 {0}) (<= {0} {end}) (<= {end} {n}))", l.t));
        if self.asks_index() && !pointer {
            if len.is_none() {
                self.hidden_call(v.ty, "deref", &e.1);
            }
            let answer = match &goal {
                Some(g) => self.ask(&g.clone(), &[l.t.clone(), end.clone(), len.clone().unwrap()]),
                None => Answer::Unknown,
            };
            self.note_index(&e.1, answer == Answer::Proven);
            if answer != Answer::Proven {
                let mut d = Diag::new(e.1.clone(), "cannot prove that this part is inside the array");
                match (&answer, &len) {
                    (_, None) => {
                        d.label(format!("the length of `{}` is not known here", v.ty));
                        d.help("borrow its elements first and use them: `T[] s = list;`, then `s.len` and `s[1..3]`");
                    }
                    (Answer::No(v), _) => {
                        d.label(match v.as_slice() {
                            [Some(l), Some(h), Some(n)] => format!("it can go from {l} up to (without) {h} when the length is {n}"),
                            _ => "it may be out of range".into(),
                        });
                        d.help("ask the caller for it with `req`, or check it first with `if`: the start is not after the end, and the end is at most `a.len`");
                    }
                    _ => {
                        d.label("too complicated for the proof");
                    }
                }
                self.report(d);
            }
        }
        if let Some(g) = goal.filter(|_| !self.in_cond || self.check_cond) {
            self.assume(&g);
        }
        let mut t = self.type_of(e);
        if t.elem().is_none() {
            t = types::intern_slice(v.ty.elem().unwrap_or(Type::Unknown));
        }
        let r = self.fresh(t);
        self.assume(&format!("(= (len {}) (- {end} {}))", r.t, l.t));
        r
    }

    /// Writes a value into a variable or a part of it (`None`: something unknown).
    fn write(&mut self, id: Option<usize>, name: &str, steps: &[Step], new: Option<Val>) {
        let Some(id) = id else { return };
        if self.st.dead() || self.hidden.contains(name) {
            return;
        }
        let old = self.st.vars[id].clone();
        let v = match new {
            Some(n) => self.with(&old, steps, n),
            None => self.changed_value(&old),
        };
        self.st.vars[id] = v;
    }

    /// Writes through a borrow or a pointer: `*r = v`, `(*r).x = v`.
    fn write_behind(&mut self, target: &Spanned<Expr>, new: Option<Val>) {
        let Some(name) = root(target).map(str::to_string) else { return };
        let id = self.find(&name);
        if let (Expr::Deref(x), Some(id), Some(v)) = (&target.0, id, new) {
            if matches!(&x.0, Expr::Var(_)) && matches!(self.st.vars[id].ty, Type::Ref(_)) {
                return self.write(Some(id), &name, &[Step::Field("*".into())], Some(v));
            }
        }
        if let Some(id) = id {
            let ty = self.st.vars[id].ty;
            self.st.vars[id] = self.fresh(ty);
        }
    }

    // ----- calls ----------------------------------------------------------

    /// The full name of the function an expression calls.
    fn callee_of(&self, e: &Spanned<Expr>) -> Option<String> {
        if let Some(n) = self.info.builtin_statics.get(&key(&e.1)) {
            return Some(n.clone());
        }
        match &e.0 {
            Expr::Call(callee, _) => match &callee.0 {
                Expr::Var(n) if self.find(n).is_none() => Some(n.clone()),
                Expr::GenericFn { name, .. } => Some(name.0.clone()),
                Expr::Path { ty, name, .. } => Some(format!("{}::{}", ty.0, name.0)),
                _ => None,
            },
            Expr::MethodCall { recv, method, path: true, .. } => match &recv.0 {
                Expr::Var(t) => Some(format!("{t}::{}", method.0)),
                _ => None,
            },
            Expr::MethodCall { method, .. } => self.types().methods.get(&key(&method.1)).cloned().flatten(),
            Expr::Variant { ty, variant, args: VariantArgs::Tuple(..), .. } => {
                Some(format!("{}::{}", ty.0, variant.0)).filter(|k| self.fns.contains_key(k))
            }
            _ => None,
        }
    }

    /// Functions of the same program are proven when needed; what comes from somewhere
    /// else (std, C) has to say itself what it promises.
    fn is_ours(&self, f: &Func) -> bool {
        let m = self.program.vis.module_at(f.name.1.start).map_or("", |m| m.0);
        !(m == "std" || m.starts_with("std::") || m == "c" || m.starts_with("c::"))
    }

    /// A proven function calls `name` at `at`: it must be proven too.
    fn demand(&mut self, name: &str, at: &Span) {
        if !self.strict || self.in_cond || self.trial > 0 || self.st.dead() {
            return;
        }
        let Some(c) = self.fns.get(name) else {
            return self.not_proven_call(shown(name), "it is not a function the compiler can prove", at);
        };
        if c.func.contracts.span.is_some() || c.func.trusted.is_some() {
            return;
        }
        if c.func.c_abi {
            return self.not_proven_call(shown(name), "it is a C function; `#[proof(trusted)]` before it says that you are sure about it", at);
        }
        if !c.has_body {
            return self.not_proven_call(shown(name), "it has no body in Flint", at);
        }
        if !self.is_ours(c.func) {
            return self.not_proven_call(shown(name), "it comes from a library and has no `req` or `ens`", at);
        }
        self.queue.push((name.to_string(), Why::CalledBy(self.name.clone(), at.clone())));
    }

    fn not_proven_call(&mut self, what: &str, why: &str, at: &Span) {
        let mut d = Diag::new(at.clone(), format!("a proven function can call only proven functions, and `{what}` is not one"));
        d.label(why);
        d.help("call it from an ordinary function (without `req` and `ens`), and give the proven one only what it needs");
        self.report(d);
    }

    /// A method called without being written (`deref`, `index`, `equals`...).
    fn hidden_call(&mut self, ty: Type, method: &str, at: &Span) {
        if !self.strict || self.in_cond || self.trial > 0 || self.st.dead() {
            return;
        }
        let owner = match ty {
            Type::Struct(id) => types::struct_name(types::instance_of(id).map_or(id, |i| i.0)),
            Type::Enum(id) => types::enum_name(types::enum_instance_of(id).map_or(id, |i| i.0)),
            t => t.to_string(),
        };
        let name = format!("{owner}::{method}");
        if let Some(f) = self.fns.get(&name).map(|c| c.func) {
            if f.checks.is_empty() {
                return self.demand(&name, at);
            }
            // (It is called where no call is written, with values not followed here.)
            let what = format!("{}::{}", short(&owner), base_method_name(method));
            self.not_proven_call(&what, "it is called here without being written, so its `req` cannot be proven", at);
        } else {
            let text = format!("{}::{}", short(&owner), base_method_name(method));
            self.not_proven_call(&text, "which function it is, is not known here", at);
        }
    }

    /// The methods `==`, `<` or `.copy()` of a type call, also inside it.
    fn hidden_calls_in(&mut self, ty: Type, method: &str, at: &Span) {
        if !self.strict || self.in_cond || self.trial > 0 {
            return;
        }
        let mut todo = vec![plain(ty)];
        let mut seen = Vec::new();
        while let Some(t) = todo.pop() {
            if seen.contains(&t) {
                continue;
            }
            seen.push(t);
            match t {
                Type::Param(_) | Type::Closure(_) | Type::Unknown => self.hidden_call(t, method, at),
                Type::Struct(id) => {
                    let name = format!("{}::{method}", types::struct_name(types::instance_of(id).map_or(id, |i| i.0)));
                    if method == "clone" && !self.fns.contains_key(&name) {
                        todo.extend(types::struct_fields(id).into_iter().map(plain));
                    } else {
                        self.hidden_call(t, method, at);
                    }
                }
                Type::Enum(id) => {
                    let name = format!("{}::{method}", types::enum_name(types::enum_instance_of(id).map_or(id, |i| i.0)));
                    if self.fns.contains_key(&name) {
                        self.hidden_call(t, method, at);
                    } else {
                        todo.extend(types::enum_payloads(id).into_iter().map(plain));
                    }
                }
                Type::Tuple(id) => todo.extend(types::tuple_elems(id).into_iter().map(plain)),
                Type::Array(_) | Type::Slice(_) => todo.extend(t.elem().map(plain)),
                Type::Result(id) => {
                    let (a, b) = types::result_types(id);
                    todo.extend([plain(a), plain(b)]);
                }
                _ => {}
            }
        }
    }

    fn eval_call(&mut self, e: &Spanned<Expr>, callee: &Spanned<Expr>, args: &[Spanned<Expr>]) -> Val {
        if let Expr::Var(n) = &callee.0 {
            if n == "panic" && self.find(n).is_none() {
                self.eval_all(args);
                self.st.path = "false".into();
                return Val { t: "false".into(), ty: Type::Bool };
            }
            if (n == "Ok" || n == "Err") && self.find(n).is_none() {
                return self.unknown(e);
            }
        }
        let name = self.callee_of(e);
        if name.is_none() {
            self.eval(callee);
            self.unknown_function(&callee.1);
        }
        self.call(e, name, None, args)
    }

    /// A call of a function value: it can be any function.
    fn unknown_function(&mut self, at: &Span) {
        if self.strict && !self.in_cond && !self.st.dead() {
            self.not_proven_call("a function in a variable", "it can be any function", at);
        }
    }

    fn eval_method(&mut self, e: &Spanned<Expr>, recv: &Spanned<Expr>, method: &Spanned<String>, args: &[Spanned<Expr>], path: bool) -> Val {
        if path {
            let name = self.callee_of(e);
            if self.info.builtins.contains(&key(&e.1)) || name.as_ref().is_none_or(|n| !self.fns.contains_key(n)) {
                // `i32::parse(text)`, `T::make()`
                if self.info.trait_statics.contains_key(&key(&e.1)) {
                    self.not_proven_trait(&method.0, &method.1);
                }
                self.eval_all(args);
                let t = self.type_of(e);
                return self.fresh(t);
            }
            return self.call(e, name, None, args);
        }
        if method.0 == "copy" && args.is_empty() {
            let v = self.eval(recv);
            self.hidden_calls_in(v.ty, "clone", &method.1);
            let t = self.type_of(e);
            return match t {
                Type::Array(_) if v.ty.elem().is_some() => self.changed_value(&Val { t: v.t, ty: t }),
                t if t == v.ty && sort(t) != "V" => v,
                t => self.fresh(t),
            };
        }
        if !self.in_cond && self.info.derefs.get(&key(&method.1)).is_some_and(|d| !d.is_empty()) {
            let v = self.eval(recv);
            if v.ty.elem().is_none() {
                self.hidden_call(v.ty, "deref", &method.1);
            }
        }
        let name = self.callee_of(e);
        if name.is_none() {
            let t = self.eval(recv).ty;
            let builtin = self.info.builtins.contains(&key(&e.1)) || matches!(t, Type::Result(_)) || matches!(t, Type::Enum(id) if types::enum_name(id).starts_with("Option"));
            if !builtin {
                self.not_proven_trait(&method.0, &method.1);
            } else if method.0 == "toString" {
                self.hidden_calls_in(t, "write", &method.1);
            }
            if args.iter().any(|a| matches!(self.type_of(a), Type::Func(_) | Type::Closure(_)) || matches!(a.0, Expr::Lambda(_))) {
                self.unknown_function(&method.1);
            }
        }
        self.call(e, name, Some(recv), args)
    }

    fn not_proven_trait(&mut self, method: &str, at: &Span) {
        if self.strict && !self.in_cond && !self.st.dead() {
            self.not_proven_call(method, "which function it is, is known only when the program runs or for a concrete type", at);
        }
    }

    fn call(&mut self, e: &Spanned<Expr>, name: Option<String>, recv: Option<&Spanned<Expr>>, args: &[Spanned<Expr>]) -> Val {
        struct Lent {
            id: Option<usize>,
            root: String,
            steps: Vec<Step>,
            /// The parameter it goes to.
            param: String,
            /// It can become another array (`&mut s`, `mut T x`): not even its length stays.
            whole: bool,
        }
        let known = name.as_ref().and_then(|n| self.fns.get(n)).map(|c| (c.func, c.receiver));
        if let Some(n) = &name {
            self.demand(n, &e.1);
        }
        let mut lent: Vec<Lent> = Vec::new();
        let mut env: HashMap<String, Val> = HashMap::default();
        if let Some(r) = recv {
            let changes = match known {
                Some((_, mode)) => mode == Some(Mode::Mut),
                None => !matches!(base_method_name(method_name(e)), "copy" | "toString" | "compare" | "equals" | "isSome" | "isNone" | "isOk" | "isErr"),
            };
            let v = match expr_to_place(r).filter(|_| changes) {
                Some(p) => {
                    let (id, steps, v) = self.place(&p);
                    lent.push(Lent { id, root: p.root.0.clone(), steps, param: "this".into(), whole: false });
                    v
                }
                None => {
                    let v = self.eval(r);
                    if let Some(n) = root(r).map(str::to_string).filter(|_| changes) {
                        let id = self.find(&n);
                        lent.push(Lent { id, root: n, steps: vec![Step::Opaque], param: "this".into(), whole: false });
                    }
                    v
                }
            };
            env.insert("this".into(), v);
        }
        for (i, a) in args.iter().enumerate() {
            let param = known.and_then(|(f, _)| f.params.get(i)).filter(|p| !p.pack);
            let pname = param.map(|p| p.name.0.clone()).unwrap_or_default();
            let place = match &a.0 {
                Expr::MutRef(p) => Some(p.clone()),
                _ => None,
            };
            let v = match place {
                Some(p) => {
                    let (id, steps, v) = self.place(&p);
                    let whole = !param.is_some_and(|p| matches!(p.ty.0, TypeExpr::Array { .. }));
                    lent.push(Lent { id, root: p.root.0.clone(), steps, param: pname.clone(), whole });
                    v
                }
                None => {
                    let v = self.eval(a);
                    // `mut a[0..2]`, `&mut x`, `mut *r`: the variable behind may change.
                    if let Some(n) = lends_part(a).and_then(root).map(str::to_string) {
                        let id = self.find(&n);
                        let whole = !matches!(a.0, Expr::Slice { .. });
                        lent.push(Lent { id, root: n, steps: vec![Step::Opaque], param: String::new(), whole });
                    }
                    v
                }
            };
            if let Some(p) = param {
                if let TypeExpr::Array { len: Some(n), .. } = &p.ty.0 {
                    if v.ty.elem().is_some() {
                        self.type_facts(&v);
                        env.entry(n.0.clone()).or_insert(Val { t: self.len_term(&v.t), ty: Type::Usize });
                    }
                }
                env.insert(pname, v);
            }
        }
        // `N` that no argument gives.
        if let Some((f, _)) = known {
            for g in f.generics.iter().filter(|g| g.const_ty.is_some()) {
                if !env.contains_key(&g.name.0) {
                    let v = self.fresh(Type::from_name(&g.const_ty.as_ref().unwrap().0).unwrap_or(Type::Usize));
                    env.insert(g.name.0.clone(), v);
                }
            }
        }
        let conditions = self.conditions;
        let contract = name.as_ref().and_then(|n| conditions.get(n));
        if let (Some(c), Some((f, _))) = (contract, known) {
            self.require(e, f, &c.req, &env);
        }
        let mut after = env.clone();
        for l in lent {
            let v = match env.get(&l.param) {
                Some(old) => {
                    let new = if l.whole { self.fresh(old.ty) } else { self.changed_value(old) };
                    after.insert(l.param.clone(), new.clone());
                    Some(new)
                }
                None => None,
            };
            let steps = if v.is_some() { l.steps } else { vec![Step::Opaque] };
            if matches!(steps.as_slice(), [Step::Opaque, ..]) {
                match l.id {
                    Some(id) if l.whole => {
                        let ty = self.st.vars[id].ty;
                        self.st.vars[id] = self.fresh(ty);
                    }
                    id => self.write(id, &l.root, &[], None),
                }
            } else {
                self.write(l.id, &l.root, &steps, v);
            }
        }
        let t = self.type_of(e);
        let result = self.fresh(t);
        if let Some(c) = contract {
            after.insert(RESULT.into(), result.clone());
            for x in &c.ens {
                let t = self.condition(x, &after, false);
                self.assume(&t);
            }
        }
        result
    }

    /// `req` of the function called at `e`.
    fn require(&mut self, e: &Spanned<Expr>, f: &Func, req: &[Spanned<Expr>], env: &HashMap<String, Val>) {
        let mut all = true;
        for (i, x) in req.iter().enumerate() {
            let t = self.condition(x, env, false);
            if self.trial == 0 && !self.in_cond && (all || self.strict) {
                let answer = self.ask(&t, &[]);
                all &= answer == Answer::Proven;
                if answer != Answer::Proven && self.strict {
                    let text = f.contracts.req_text.get(i).cloned().unwrap_or_default();
                    let mut d = Diag::new(e.1.clone(), format!("cannot prove that `{text}` holds for this call of `{}`", short(&f.name.0)));
                    d.label(if answer == Answer::Unknown { "too complicated for the proof" } else { "it may not hold here" });
                    d.note(x.1.clone(), "asked for here");
                    d.help("check it before the call with `if`, or ask your own caller for it with `req`");
                    self.report(d);
                }
            }
            // Without a proof it is checked at run time, so it holds after this place.
            self.assume(&t);
        }
        if self.trial == 0 && !self.in_cond {
            self.calls.entry(key(&e.1)).or_insert((short(&f.name.0).to_string(), true)).1 &= all;
        }
    }

    /// The term of a condition of a contract with these values of its names.
    fn condition(&mut self, x: &Spanned<Expr>, env: &HashMap<String, Val>, check: bool) -> String {
        let scopes = std::mem::replace(&mut self.scopes, vec![HashMap::default()]);
        let dollars = std::mem::take(&mut self.dollars);
        let saved = (self.in_cond, self.check_cond);
        (self.in_cond, self.check_cond) = (true, check);
        let vars = self.st.vars.clone();
        let mut names: Vec<_> = env.iter().collect();
        names.sort_by(|a, b| a.0.cmp(b.0));
        for (n, v) in names {
            self.declare(n, v.clone());
        }
        let t = self.eval_bool(x);
        (self.in_cond, self.check_cond) = saved;
        self.scopes = scopes;
        self.dollars = dollars;
        self.st.vars = vars;
        t
    }

    fn lambda(&mut self, f: &Func) {
        // It runs later, any number of times: a variable that changes anywhere has any value.
        let before = self.st.clone();
        let changed: Vec<(usize, Type)> = self.scopes.iter().flatten().filter(|(n, _)| self.changed.contains(*n) || self.shared.contains(*n)).map(|(_, i)| (*i, self.st.vars[*i].ty)).collect();
        for (i, ty) in changed {
            self.st.vars[i] = self.fresh(ty);
        }
        let loops = std::mem::take(&mut self.loops);
        let dollars = std::mem::take(&mut self.dollars);
        let outside = std::mem::replace(&mut self.in_lambda, true);
        self.scopes.push(HashMap::default());
        for p in &f.params {
            let v = self.fresh(self.var_type(&p.name.1).unwrap_or(Type::Unknown));
            self.declare(&p.name.0, v);
        }
        self.block(&f.body);
        self.scopes.pop();
        self.in_lambda = outside;
        self.loops = loops;
        self.dollars = dollars;
        self.st = before;
    }

    // ----- functions ------------------------------------------------------

    /// Walks through a function: `why` it must be proven, `None` for an ordinary one.
    fn function(&mut self, name: &str, why: Option<Why>) {
        let c = &self.fns[name];
        let (f, receiver) = (c.func, c.receiver);
        if !c.has_body {
            return;
        }
        self.solver.reset();
        self.solver.say("(declare-sort V 0)");
        self.solver.say("(declare-fun len (V) Int)");
        for s in ["Int", "Bool", "V"] {
            self.solver.say(&format!("(declare-fun el{s} (V) (Array Int {s}))"));
        }
        self.name = name.to_string();
        self.strict = why.is_some();
        self.st = State { vars: Vec::new(), path: "true".into() };
        self.scopes = vec![HashMap::default()];
        self.loops.clear();
        self.in_lambda = false;
        self.entry.clear();
        self.look_through(f);
        if receiver.is_some() {
            let at = self.this_span(name);
            let ty = at.and_then(|s| self.var_type(&s)).unwrap_or(Type::Unknown);
            let v = self.fresh(ty);
            self.entry.insert("this".into(), v.clone());
            self.declare("this", v);
        }
        for p in &f.params {
            let ty = if p.pack { Type::Unknown } else { self.var_type(&p.name.1).unwrap_or(Type::Unknown) };
            let v = self.fresh(ty);
            self.entry.insert(p.name.0.clone(), v.clone());
            self.declare(&p.name.0, v);
        }
        let conditions = self.conditions;
        if let Some(c) = conditions.get(name) {
            let env = self.entry.clone();
            for x in &c.req {
                let t = self.condition(x, &env, self.strict);
                self.assume(&t);
            }
        }
        self.block(&f.body);
        if !self.st.dead() {
            let end = f.body.last().map_or(f.name.1.clone(), |s| s.1.clone());
            self.leave(None, &end);
        }
    }

    fn this_span(&self, name: &str) -> Option<Span> {
        self.program.impls.iter().flat_map(|i| i.methods.iter().map(move |m| (i, m))).find(|(i, m)| name == format!("{}::{}", i.target.0, m.func.name.0)).and_then(|(_, m)| m.receiver.as_ref().map(|r| r.1.clone()))
    }

    /// The function returns here: `ens` has to hold.
    fn leave(&mut self, result: Option<Val>, at: &Span) {
        if self.in_lambda || self.in_cond || !self.strict || self.trial > 0 || self.st.dead() {
            return;
        }
        let conditions = self.conditions;
        let name = self.name.clone();
        let Some(c) = conditions.get(&name).filter(|c| !c.ens.is_empty()) else { return };
        let callee = &self.fns[&name];
        let (f, receiver) = (callee.func, callee.receiver);
        // `mut` parameters have the value at the end, the others the one from the start.
        let mut env = self.entry.clone();
        let muts = f.params.iter().filter(|p| p.mode == Mode::Mut).map(|p| p.name.0.clone());
        let muts: Vec<String> = muts.chain((receiver == Some(Mode::Mut)).then(|| "this".to_string())).collect();
        for n in muts {
            if let Some(id) = self.scopes.first().and_then(|s| s.get(&n)).copied() {
                let v = self.read_var(id, &n);
                env.insert(n, v);
            }
        }
        let ret = self.contract_types.vars.get(&key(&f.ret.1)).map(|t| t.base).unwrap_or(Type::Unknown);
        let result = result.unwrap_or_else(|| self.fresh(ret));
        env.insert(RESULT.into(), result);
        let before = self.st.clone();
        for (i, x) in c.ens.iter().enumerate() {
            let t = self.condition(x, &env, true);
            let answer = self.ask(&t, &[]);
            if answer != Answer::Proven {
                let text = f.contracts.ens_text.get(i).cloned().unwrap_or_default();
                let mut d = Diag::new(x.1.clone(), format!("cannot prove that `{text}` holds when `{}` returns", short(&name)));
                d.label(if answer == Answer::Unknown { "too complicated for the proof" } else { "it may not hold" });
                d.note(at.clone(), "for the return here");
                d.help("change the code so that it holds, or ask the caller for what is missing with `req`");
                self.errors.push(d);
            }
            self.assume(&t);
        }
        self.st = before;
    }

    // ----- statements -----------------------------------------------------

    fn block(&mut self, b: &[Spanned<Stmt>]) {
        self.scopes.push(HashMap::default());
        for s in b {
            self.stmt(s);
        }
        self.scopes.pop();
    }

    fn stmt(&mut self, (s, span): &Spanned<Stmt>) {
        match s {
            Stmt::Let { name, value, .. } | Stmt::Const { name, value, .. } => {
                let v = self.eval(value);
                self.declare_as(name, v);
            }
            Stmt::LetTuple { names, value } => {
                let v = self.eval(value);
                for (i, (_, n)) in names.iter().enumerate() {
                    let x = match self.field(&v, &i.to_string()) {
                        Some(x) => x,
                        None => self.fresh(self.var_type(&n.1).unwrap_or(Type::Unknown)),
                    };
                    self.declare_as(n, x);
                }
            }
            Stmt::Uninit { name, .. } => {
                let v = self.fresh(self.var_type(&name.1).unwrap_or(Type::Unknown));
                self.declare(&name.0, v);
            }
            Stmt::Assign { target, value } => {
                let v = self.eval(value);
                if target.path.is_empty() {
                    if let Some(id) = self.find(&target.root.0) {
                        let ty = self.st.vars[id].ty;
                        let v = self.fit(v, ty);
                        self.st.vars[id] = v;
                    }
                } else {
                    let (id, steps, _) = self.place(target);
                    self.write(id, &target.root.0, &steps, Some(v));
                }
            }
            Stmt::DerefAssign { target, value } => {
                let v = self.eval(value);
                self.eval(target);
                self.write_behind(target, Some(v));
            }
            Stmt::Expr(e) => {
                self.eval(e);
            }
            Stmt::Return(v) => {
                let v = v.as_ref().map(|v| self.eval(v));
                self.leave(v, span);
                self.st.path = "false".into();
            }
            Stmt::If { cond, then_block, else_block } => {
                let c = self.eval_bool(cond);
                self.either(&c, |p| p.block(then_block), |p| p.block(else_block.as_deref().unwrap_or(&[])));
            }
            Stmt::Unsafe(b) | Stmt::Block(b) => self.block(b),
            // Runs when compiling.
            Stmt::ConstBlock(_) | Stmt::Func(_) => {}
            Stmt::Match { value, arms } => self.run_match(value, arms),
            Stmt::Value(e) => {
                let v = self.eval(e);
                if let Some(r) = self.arm_values.last().cloned() {
                    if sort(r.ty) == sort(v.ty) {
                        self.assume(&format!("(= {} {})", r.t, v.t));
                    }
                }
            }
            Stmt::While { cond, body } => self.run_loop(body, Some(cond), &[], true, &mut |_| {}, None),
            Stmt::DoWhile { body, cond } => self.run_loop(body, Some(cond), &[], false, &mut |_| {}, None),
            Stmt::For { init, cond, step, body } => {
                self.scopes.push(HashMap::default());
                for s in init {
                    self.stmt(s);
                }
                self.run_loop(body, cond.as_ref(), step, true, &mut |_| {}, None);
                self.scopes.pop();
            }
            Stmt::Foreach { mutable, var, iter, body } => self.foreach(*mutable, var, iter, body),
            Stmt::Break => {
                let s = self.st.clone();
                if let Some(l) = self.loops.last_mut() {
                    l.breaks.push(s);
                }
                self.st.path = "false".into();
            }
            Stmt::Continue => {
                let s = self.st.clone();
                if let Some(l) = self.loops.last_mut() {
                    l.continues.push(s);
                }
                self.st.path = "false".into();
            }
            Stmt::Asm { operands, .. } => {
                for o in operands {
                    if let Some(p) = &o.place {
                        let (id, _, _) = self.place(p);
                        self.write(id, &p.root.0, &[], None);
                    } else {
                        self.eval(&o.value);
                    }
                }
            }
        }
    }

    fn run_match(&mut self, value: &Spanned<Expr>, arms: &[MatchArm]) {
        self.eval(value);
        let n = self.st.vars.len();
        let start = self.st.clone();
        let mut ends = Vec::new();
        for a in arms {
            self.st = start.clone();
            let c = if arms.len() == 1 { "true".to_string() } else { self.fresh_bool() };
            self.st.path = self.path_and(&c);
            self.scopes.push(HashMap::default());
            for b in a.names() {
                let x = self.fresh(self.var_type(&b.1).unwrap_or(Type::Unknown));
                self.declare(&b.0, x);
            }
            self.block(&a.body);
            self.scopes.pop();
            ends.push(self.st.clone());
        }
        self.st = start;
        self.st = self.join_all(ends, n);
    }

    fn foreach(&mut self, mutable: bool, var: &Spanned<String>, iter: &ForeachIter, body: &Block) {
        let ty = self.var_type(&var.1).unwrap_or(Type::Unknown);
        match iter {
            ForeachIter::Range { lo, hi, inclusive } => {
                let (l, h) = (self.eval(lo), self.eval(hi));
                let end = if *inclusive { "<=" } else { "<" };
                let ty = if ty == Type::Unknown { l.ty } else { ty };
                self.run_loop(body, None, &[], true, &mut |p: &mut Self| {
                    let v = p.fresh(ty);
                    if sort(ty) == "Int" && sort(l.ty) == "Int" && sort(h.ty) == "Int" {
                        p.assume(&format!("(and (<= {} {1}) ({end} {1} {2}))", l.t, v.t, h.t));
                    }
                    p.declare(&var.0, v);
                }, None);
            }
            ForeachIter::Items(e) => {
                let items = self.eval(e);
                if items.ty.elem().is_none() && !matches!(&e.0, Expr::Var(n) if self.is_pack(n)) {
                    // `iter()` and `next()` of the value's type.
                    let method = if self.info.iter_calls.contains(&key(&e.1)) { "iter" } else { "next" };
                    self.hidden_call(items.ty, method, &e.1);
                }
                let lent = if mutable { expr_to_place(e) } else { None };
                let changed = if mutable { root(e).map(str::to_string) } else { None };
                let id = changed.as_ref().and_then(|n| self.find(n));
                self.run_loop(body, None, &[], true, &mut |p: &mut Self| {
                    let now = match (id, expr_is_var(e)) {
                        (Some(id), true) => p.st.vars[id].clone(),
                        _ => items.clone(),
                    };
                    let v = if now.ty.elem().is_some() {
                        let k = p.fresh(Type::Usize);
                        p.assume(&format!("(< {} (len {}))", k.t, now.t));
                        let x = p.elem(&now, &k.t);
                        p.fit(x, ty)
                    } else {
                        p.fresh(ty)
                    };
                    p.declare(&var.0, v);
                    // Changed through the variable, all the time from here on.
                    if let Some(place) = &lent {
                        let (id, steps, now) = p.place(place);
                        let new = p.changed_value(&now);
                        p.write(id, &place.root.0, &steps, Some(new));
                    }
                }, changed.clone());
            }
        }
    }

    fn is_pack(&self, n: &str) -> bool {
        self.fns.get(&self.name).is_some_and(|c| c.func.params.iter().any(|p| p.pack && p.name.0 == *n))
    }

    /// A loop. What changes in it has any value at its start, as far as the guesses do
    /// not say more; a guess is kept when one round keeps it. `bind` declares the
    /// variable of `foreach`; without `cond` the loop may end before any round
    /// (`foreach`) or never (`for (;;)`).
    fn run_loop(&mut self, body: &Block, cond: Option<&Spanned<Expr>>, step: &[Spanned<Stmt>], test_first: bool, bind: &mut dyn FnMut(&mut Self), also: Option<String>) {
        if self.st.dead() {
            // (Nothing here is reached; `break` must still find its loop.)
            return;
        }
        let mut names = HashSet::default();
        self.changes(body, &mut names);
        self.changes(step, &mut names);
        if let Some(c) = cond {
            let found = std::cell::RefCell::new(&mut names);
            walk_expr(c, &mut |e| self.changes_in(e, &mut found.borrow_mut()), &mut |s| self.changes_stmt(s, &mut found.borrow_mut()));
        }
        names.extend(also);
        let mut ids: Vec<usize> = names.iter().filter_map(|n| self.find(n)).collect();
        ids.sort();
        ids.dedup();
        let is_foreach = cond.is_none() && step.is_empty() && !self.is_endless(body, cond, step, bind);
        let start = self.st.clone();
        let n = start.vars.len();
        let mut guesses = self.guesses(&ids, body, cond);
        let mut round = 0;
        while !guesses.is_empty() {
            round += 1;
            if round > LOOP_ROUNDS {
                guesses.clear();
                break;
            }
            self.trial += 1;
            self.solver.push();
            self.st = start.clone();
            self.loop_head(&ids, &guesses);
            let (next, _) = self.loop_round(body, cond, step, test_first, bind, is_foreach, n);
            self.st = next;
            let terms: Vec<String> = guesses.iter().map(|g| self.guess_term(g)).collect();
            let mut keep = vec![true; guesses.len()];
            if !self.proven(&format!("(and true {})", terms.join(" "))) {
                for (k, t) in keep.iter_mut().zip(&terms) {
                    *k = self.proven(t);
                }
            }
            self.solver.pop();
            self.trial -= 1;
            let mut it = keep.iter();
            let count = guesses.len();
            guesses.retain(|_| *it.next().unwrap());
            if guesses.len() == count {
                break;
            }
        }
        self.st = start;
        self.loop_head(&ids, &guesses);
        let (_, end) = self.loop_round(body, cond, step, test_first, bind, is_foreach, n);
        self.st = end;
    }

    /// `for (;;)` has no condition and never ends by itself; `foreach` has none here
    /// either, but ends. They are told apart by the variable `foreach` declares.
    fn is_endless(&mut self, _body: &Block, cond: Option<&Spanned<Expr>>, _step: &[Spanned<Stmt>], bind: &mut dyn FnMut(&mut Self)) -> bool {
        if cond.is_some() {
            return false;
        }
        let before = self.st.clone();
        self.solver.push();
        self.scopes.push(HashMap::default());
        bind(self);
        let declares = !self.scopes.pop().unwrap().is_empty();
        self.solver.pop();
        self.st = before;
        !declares
    }

    fn loop_head(&mut self, ids: &[usize], guesses: &[Guess<'p>]) {
        for &i in ids {
            let ty = self.st.vars[i].ty;
            self.st.vars[i] = self.fresh(ty);
        }
        for g in guesses {
            let t = self.guess_term(g);
            self.assume(&t);
        }
    }

    /// One round: the state at the start of the next one, and the state after the loop.
    #[allow(clippy::too_many_arguments)]
    fn loop_round(&mut self, body: &Block, cond: Option<&Spanned<Expr>>, step: &[Spanned<Stmt>], test_first: bool, bind: &mut dyn FnMut(&mut Self), foreach: bool, n: usize) -> (State, State) {
        let mut ends = Vec::new();
        self.loops.push(LoopCtx::default());
        let test = |p: &mut Self, ends: &mut Vec<State>| {
            let c = match cond {
                Some(c) => p.eval_bool(c),
                None if foreach => p.fresh_bool(),
                None => "true".to_string(),
            };
            let mut out = p.st.clone();
            out.path = p.path_and(&not(&c));
            ends.push(out);
            p.st.path = p.path_and(&c);
        };
        if test_first {
            test(self, &mut ends);
        }
        self.scopes.push(HashMap::default());
        bind(self);
        self.block(body);
        self.scopes.pop();
        let mut ways = std::mem::take(&mut self.loops.last_mut().unwrap().continues);
        ways.push(self.st.clone());
        self.st = self.join_all(ways, n);
        for s in step {
            self.stmt(s);
        }
        if !test_first {
            test(self, &mut ends);
        }
        let mut next = self.st.clone();
        next.vars.truncate(n);
        ends.extend(self.loops.pop().unwrap().breaks);
        let end = self.join_all(ends, n);
        (next, end)
    }

    /// What may stay true in a loop that changes the variables `ids`: all of it is true now.
    fn guesses(&mut self, ids: &[usize], body: &Block, cond: Option<&Spanned<Expr>>) -> Vec<Guess<'p>> {
        let mut out = Vec::new();
        for &i in ids {
            let v = self.st.vars[i].clone();
            match v.ty {
                t if t.is_int() => {
                    out.push(Guess::AtLeast(i, v.t.clone()));
                    out.push(Guess::AtMost(i, v.t));
                }
                Type::Slice(_) => out.push(Guess::SameLen(i, v.t)),
                Type::Struct(_) | Type::Tuple(_) => {
                    for (f, t) in self.parts(v.ty).unwrap_or_default().into_iter().take(16) {
                        let term = self.field_term(&v.t, &f, t);
                        if t.elem().is_some() || sort(t) != "V" {
                            out.push(Guess::SameField(i, f, term));
                        }
                    }
                }
                _ => {}
            }
        }
        // Variables compared with others that the loop uses.
        let mut used: Vec<usize> = Vec::new();
        {
            let mut see = |e: &Spanned<Expr>| {
                if let Expr::Var(n) = &e.0 {
                    if let Some(i) = self.find(n) {
                        if !used.contains(&i) {
                            used.push(i);
                        }
                    }
                }
            };
            if let Some(c) = cond {
                walk_expr(c, &mut see, &mut |_| {});
            }
            walk_block(body, &mut see, &mut |_| {});
        }
        for i in ids {
            if !used.contains(i) {
                used.push(*i);
            }
        }
        let ints: Vec<usize> = used.iter().copied().filter(|&i| self.st.vars[i].ty.is_int()).take(LOOP_VARS).collect();
        let arrays: Vec<usize> = used.iter().copied().filter(|&i| self.st.vars[i].ty.elem().is_some()).take(LOOP_VARS).collect();
        let mut pairs = Vec::new();
        for &a in &ints {
            for &b in &ints {
                if a != b && (ids.contains(&a) || ids.contains(&b)) {
                    pairs.push(Guess::LessEq(a, b));
                }
            }
            for &s in &arrays {
                if ids.contains(&a) {
                    pairs.push(Guess::InLen(a, s));
                }
            }
        }
        pairs.extend(self.condition_guesses(body, cond));
        // `while (i < a.len - 1)`: `i` stops there.
        let mut limits = Vec::new();
        if let Some(c) = cond {
            compared(c, &mut limits);
        }
        for (x, limit, below) in limits {
            let Some(i) = self.find(x).filter(|i| ids.contains(i) && self.st.vars[*i].ty.is_int()) else { continue };
            let v = self.only_value(limit);
            if sort(v.ty) == "Int" {
                pairs.push(if below { Guess::AtMost(i, v.t) } else { Guess::AtLeast(i, v.t) });
            }
        }
        for g in pairs {
            let t = self.guess_term(&g);
            if self.proven(&t) {
                out.push(g);
            }
        }
        out
    }

    /// The value of an expression that the program does not compute here: what
    /// computing it would say (that `a + 1` fits) is not known.
    fn only_value(&mut self, e: &Spanned<Expr>) -> Val {
        let before = self.st.clone();
        let c = self.fresh_bool();
        self.st.path = self.path_and(&c);
        self.trial += 1;
        let v = self.eval(e);
        self.trial -= 1;
        self.st = before;
        v
    }

    fn condition_guesses(&self, body: &Block, cond: Option<&Spanned<Expr>>) -> Vec<Guess<'p>> {
        let conditions = self.conditions;
        let mut out = Vec::new();
        if let Some(c) = conditions.get(&self.name).filter(|_| !self.in_lambda) {
            let names: Vec<_> = self.entry.keys().map(|n| (n.clone(), None)).collect();
            out.extend(c.req.iter().chain(&c.ens).filter(|x| !mentions(x, RESULT)).map(|x| Guess::Cond(x, names.clone())));
        }
        let mut see = |e: &Spanned<Expr>| {
            let Some(k) = self.callee_of(e) else { return };
            let (Some(c), Some(f)) = (conditions.get(&k), self.fns.get(&k)) else { return };
            let mut args: Vec<(String, Option<Spanned<Expr>>)> = Vec::new();
            if let Expr::MethodCall { recv, path: false, .. } = &e.0 {
                args.push(("this".into(), Some((**recv).clone())));
            }
            args.extend(f.func.params.iter().zip(call_args(&e.0)).map(|(p, a)| (p.name.0.clone(), Some(a.clone()))));
            // What is known before the loop, not in it.
            args.retain(|a| a.1.as_ref().is_some_and(|a| simple(a) && root_known(a, &|n| self.find(n).is_some())));
            for x in &c.req {
                if f.func.params.iter().map(|p| p.name.0.as_str()).chain(["this"]).all(|n| !mentions(x, n) || args.iter().any(|a| a.0 == n)) {
                    out.push(Guess::Cond(x, args.clone()));
                }
            }
        };
        if let Some(c) = cond {
            walk_expr(c, &mut see, &mut |_| {});
        }
        walk_block(body, &mut see, &mut |_| {});
        out.retain(|g| !matches!(g, Guess::Cond(x, _) if matches!(x.0, Expr::Bool(_))));
        out.truncate(LOOP_CONDS);
        out
    }

    fn guess_term(&mut self, g: &Guess<'p>) -> String {
        if let Guess::Cond(x, args) = g {
            let mut env = HashMap::default();
            for (n, a) in args {
                let v = match a {
                    Some(a) => self.only_value(a),
                    None => match self.find(n) {
                        Some(id) => self.read_var(id, n),
                        None => continue,
                    },
                };
                env.insert(n.clone(), v);
            }
            return self.condition(x, &env, false);
        }
        let v = |i: &usize| self.st.vars[*i].t.clone();
        match g {
            Guess::Cond(..) => unreachable!(),
            Guess::AtLeast(i, t) => format!("(>= {} {t})", v(i)),
            Guess::AtMost(i, t) => format!("(<= {} {t})", v(i)),
            Guess::LessEq(a, b) => format!("(<= {} {})", v(a), v(b)),
            Guess::InLen(i, a) => format!("(<= {} (len {}))", v(i), v(a)),
            Guess::SameLen(i, t) => format!("(= (len {}) (len {t}))", v(i)),
            Guess::SameField(i, f, t) => {
                let now = self.st.vars[*i].clone();
                let ty = self.parts(now.ty).and_then(|p| p.into_iter().find(|x| x.0 == *f)).map_or(Type::Unknown, |x| x.1);
                let term = self.field_term(&now.t, f, ty);
                if ty.elem().is_some() { format!("(= (len {term}) (len {t}))") } else { format!("(= {term} {t})") }
            }
        }
    }

    // ----- what changes ---------------------------------------------------

    /// The names of variables that code may change.
    fn changes(&self, b: &[Spanned<Stmt>], out: &mut HashSet<String>) {
        let found = std::cell::RefCell::new(std::mem::take(out));
        walk_block(b, &mut |e| self.changes_in(e, &mut found.borrow_mut()), &mut |s| self.changes_stmt(s, &mut found.borrow_mut()));
        *out = found.into_inner();
    }

    fn changes_stmt(&self, s: &Stmt, out: &mut HashSet<String>) {
        match s {
            Stmt::Assign { target, .. } => {
                out.insert(target.root.0.clone());
            }
            Stmt::DerefAssign { target, .. } => out.extend(root(target).map(str::to_string)),
            Stmt::Foreach { mutable: true, iter: ForeachIter::Items(e), .. } => out.extend(root(e).map(str::to_string)),
            Stmt::Asm { operands, .. } => out.extend(operands.iter().filter_map(|o| o.place.as_ref()).map(|p| p.root.0.clone())),
            _ => {}
        }
    }

    fn changes_in(&self, e: &Spanned<Expr>, out: &mut HashSet<String>) {
        match &e.0 {
            Expr::IncDec { place, .. } | Expr::MutRef(place) => {
                out.insert(place.root.0.clone());
            }
            Expr::DerefIncDec { target: x, .. } | Expr::Slice { mutable: true, base: x, .. } | Expr::MutOf(x) | Expr::AddrOf { mutable: true, inner: x, .. } => out.extend(root(x).map(str::to_string)),
            Expr::MethodCall { recv, path: false, .. } => {
                if self.changes_receiver(e) {
                    out.extend(root(recv).map(str::to_string));
                }
            }
            _ => {}
        }
    }

    fn changes_receiver(&self, e: &Spanned<Expr>) -> bool {
        match self.info.types.methods.get(&match &e.0 {
            Expr::MethodCall { method, .. } => key(&method.1),
            _ => return false,
        }).cloned().flatten().and_then(|k| self.fns.get(&k)) {
            Some(c) => c.receiver == Some(Mode::Mut),
            None => !matches!(base_method_name(method_name(e)), "copy" | "toString" | "compare" | "equals" | "isSome" | "isNone" | "isOk" | "isErr"),
        }
    }

    /// Finds the variables that a kept borrow, a lambda or a pointer may change.
    fn look_through(&mut self, f: &Func) {
        let mut changed = HashSet::default();
        self.changes(&f.body, &mut changed);
        self.changed = changed;
        // The types of variables by name.
        let mut tys: HashMap<String, Vec<Ty>> = HashMap::default();
        let mut note = |n: &Spanned<String>, info: &Info| {
            let t = info.types.vars.get(&key(&n.1)).copied().unwrap_or(Ty::unknown());
            tys.entry(n.0.clone()).or_default().push(t);
        };
        let info = self.info;
        f.params.iter().for_each(|p| note(&p.name, info));
        if let Some(s) = self.this_span(&self.name) {
            note(&("this".to_string(), s), info);
        }
        walk_block(&f.body, &mut |_| {}, &mut |s| match s {
            Stmt::Let { name, .. } | Stmt::Uninit { name, .. } | Stmt::Const { name, .. } => note(name, info),
            Stmt::Foreach { var, .. } => note(var, info),
            Stmt::LetTuple { names, .. } => names.iter().for_each(|n| note(&n.1, info)),
            Stmt::Match { arms, .. } => arms.iter().flat_map(|a| a.names()).for_each(|n| note(n, info)),
            _ => {}
        });
        let mut look = Look { p: self, tys, shared: HashSet::default(), hidden: HashSet::default() };
        look.block(&f.body);
        let (shared, hidden) = (look.shared, look.hidden);
        self.shared = shared;
        self.hidden = hidden;
    }
}

/// See [`Prover::look_through`].
struct Look<'a, 'p> {
    p: &'a Prover<'p>,
    tys: HashMap<String, Vec<Ty>>,
    shared: HashSet<String>,
    hidden: HashSet<String>,
}

impl Look<'_, '_> {
    fn block(&mut self, b: &[Spanned<Stmt>]) {
        for (s, _) in b {
            if let Stmt::Expr(e) = s {
                // The result is not kept.
                self.expr(e, false, Some(Ty::value(Type::Void)));
                continue;
            }
            stmt_exprs(s, &mut |e| self.expr(e, false, None));
            stmt_blocks(s, &mut |b| self.block(b));
        }
    }

    fn share(&mut self, name: Option<&str>) {
        self.shared.extend(name.map(str::to_string));
    }

    /// `lent`: only for the call it is an argument of. `ty`: the type of the value,
    /// when it is known from around.
    fn expr(&mut self, e: &Spanned<Expr>, lent: bool, ty: Option<Ty>) {
        let own = self.p.info.types.of(e).or(ty);
        match &e.0 {
            Expr::MutRef(p) => {
                if !lent {
                    self.share(Some(&p.root.0));
                }
            }
            Expr::Slice { mutable: true, base, .. } if !lent => self.share(root(base)),
            Expr::MutOf(x) => {
                // `mut pick(mut a)`: `a` is lent as long as the result is used.
                let t = own.map(|t| Ty { base: t.base, reference: types::RefKind::Mut });
                if !lent {
                    self.share(root(x));
                }
                return self.expr(x, lent, t);
            }
            Expr::Own(x) | Expr::Try(x) => return self.expr(x, false, own),
            // The variable itself can change through it, also which array it lends.
            Expr::AddrOf { mutable, raw, inner } if (*mutable && !lent) || *raw => self.hidden.extend(root(inner).map(str::to_string)),
            Expr::Lambda(f) => {
                let mut names = HashSet::default();
                self.p.changes(&f.body, &mut names);
                self.hidden.extend(names);
                return self.block(&f.body);
            }
            Expr::Match { arms, .. } => arms.iter().for_each(|a| self.block(&a.body)),
            Expr::Call(..) | Expr::MethodCall { .. } | Expr::Variant { args: VariantArgs::Tuple(..), .. } => {
                let safe = !self.keeps(e, own);
                if let Expr::MethodCall { recv, path: false, .. } = &e.0 {
                    if !safe && self.p.changes_receiver(e) {
                        self.share(root(recv));
                    }
                    self.expr(recv, true, None);
                }
                if let Expr::Call(f, _) = &e.0 {
                    self.expr(f, true, None);
                }
                for a in call_args(&e.0) {
                    self.expr(a, safe, None);
                }
                return;
            }
            _ => {}
        }
        for c in children(&e.0) {
            self.expr(c, false, None);
        }
    }

    /// Whether what a call was lent for changing may stay lent after it: in its
    /// result, or in another argument.
    fn keeps(&self, e: &Spanned<Expr>, ty: Option<Ty>) -> bool {
        let holds = |t: Ty| t.reference == types::RefKind::Mut || changes_through(t.base) || matches!(t.base, Type::Closure(_));
        let copied = self.p.info.value_results.contains(&key(&e.1));
        if !copied && ty.is_none_or(holds) {
            return true;
        }
        let mut into: Vec<&Spanned<Expr>> = call_args(&e.0).iter().filter(|a| lends_part(a).is_some() || matches!(a.0, Expr::MutRef(_))).collect();
        if let Expr::MethodCall { recv, path: false, .. } = &e.0 {
            into.push(recv);
        }
        // One thing alone has nowhere to be kept, except in itself.
        into.len() > 1
            && into.iter().any(|a| {
                let part = lends_part(a);
                match root(part.unwrap_or(a)).and_then(|n| self.tys.get(n)) {
                    Some(ts) => ts.iter().any(|t| changes_through(t.base) || matches!(t.base, Type::Closure(_))),
                    None => true,
                }
            })
    }
}

// ----- the tree -------------------------------------------------------------

fn call_args(e: &Expr) -> &[Spanned<Expr>] {
    match e {
        Expr::Call(_, a) | Expr::MethodCall { args: a, .. } | Expr::Variant { args: VariantArgs::Tuple(a, _), .. } => a,
        _ => &[],
    }
}

fn method_name(e: &Spanned<Expr>) -> &str {
    match &e.0 {
        Expr::MethodCall { method, .. } => &method.0,
        _ => "",
    }
}

fn expr_is_var(e: &Spanned<Expr>) -> bool {
    match &e.0 {
        Expr::Var(_) => true,
        Expr::MutRef(p) => p.path.is_empty(),
        _ => false,
    }
}

/// The variable a place starts with.
fn root(e: &Spanned<Expr>) -> Option<&str> {
    match &e.0 {
        Expr::Var(n) => Some(n),
        Expr::MutRef(p) => Some(&p.root.0),
        Expr::Field { base: x, .. } | Expr::Index { base: x, .. } | Expr::Slice { base: x, .. } | Expr::Deref(x) | Expr::MutOf(x) | Expr::Try(x) | Expr::AddrOf { inner: x, .. } => root(x),
        // `mut b.getMut()`, `b.add(1).add(2)`: the value behind.
        Expr::MethodCall { recv, path: false, .. } => root(recv),
        _ => None,
    }
}

/// `mut a[0..2]`, `&mut x`, `mut *r`: what an argument lends for changing.
fn lends_part(e: &Spanned<Expr>) -> Option<&Spanned<Expr>> {
    match &e.0 {
        Expr::Slice { mutable: true, .. } | Expr::MutOf(_) | Expr::AddrOf { mutable: true, .. } => Some(e),
        _ => None,
    }
}

/// The expressions directly in an expression, in the order they are evaluated.
pub(crate) fn children(e: &Expr) -> Vec<&Spanned<Expr>> {
    fn place(p: &Place) -> Vec<&Spanned<Expr>> {
        p.path.iter().filter_map(|s| if let Seg::Index(i, _) = s { Some(&**i) } else { None }).collect()
    }
    match e {
        Expr::Spread(_) | Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Str(_) | Expr::Bytes(_) | Expr::Char(_) | Expr::Var(_) | Expr::Dollar | Expr::Undefined | Expr::HasTrait(_) | Expr::Path { .. } | Expr::GenericFn { .. } | Expr::Lambda(_) => Vec::new(),
        Expr::MutRef(p) | Expr::IncDec { place: p, .. } => place(p),
        Expr::Own(x) | Expr::MutOf(x) | Expr::Try(x) | Expr::Deref(x) | Expr::Unary(_, x) => vec![x],
        Expr::Legacy { inner: x, .. } | Expr::Cast { inner: x, .. } | Expr::PtrCast { inner: x, .. } | Expr::AddrOf { inner: x, .. } | Expr::DerefIncDec { target: x, .. } | Expr::Field { base: x, .. } => vec![x],
        Expr::Binary(a, _, b) | Expr::Index { base: a, index: b } => vec![a, b],
        Expr::Ternary(a, b, c) | Expr::Slice { base: a, lo: b, hi: c, .. } => vec![a, b, c],
        // (the arms are blocks, see `arm_bodies`)
        Expr::Match { value, .. } => vec![value],
        Expr::Tuple(xs) | Expr::Array(xs) => xs.iter().collect(),
        Expr::Call(x, xs) | Expr::MethodCall { recv: x, args: xs, .. } | Expr::ArrayRepeat { value: x, counts: xs } => std::iter::once(&**x).chain(xs).collect(),
        Expr::StructLit { fields, .. } | Expr::Variant { args: VariantArgs::Named(fields), .. } => fields.iter().map(|f| &f.1).collect(),
        Expr::Variant { args: VariantArgs::Tuple(xs, _), .. } => xs.iter().collect(),
        Expr::Variant { args: VariantArgs::None, .. } => Vec::new(),
    }
}

/// The expressions directly in a statement (not in its blocks).
pub(crate) fn stmt_exprs<'a>(s: &'a Stmt, f: &mut dyn FnMut(&'a Spanned<Expr>)) {
    let place = |p: &'a Place, f: &mut dyn FnMut(&'a Spanned<Expr>)| {
        p.path.iter().for_each(|s| if let Seg::Index(i, _) = s { f(i) });
    };
    match s {
        Stmt::Let { value, .. } | Stmt::LetTuple { value, .. } | Stmt::Const { value, .. } | Stmt::Match { value, .. } => f(value),
        Stmt::Assign { target, value } => {
            f(value);
            place(target, f);
        }
        Stmt::DerefAssign { target, value } => {
            f(value);
            f(target);
        }
        Stmt::Asm { operands, .. } => operands.iter().for_each(|o| {
            f(&o.value);
            if let Some(p) = &o.place {
                place(p, f);
            }
        }),
        Stmt::If { cond, .. } | Stmt::While { cond, .. } | Stmt::DoWhile { cond, .. } => f(cond),
        Stmt::For { cond, .. } => cond.iter().for_each(f),
        Stmt::Foreach { iter: ForeachIter::Items(e), .. } | Stmt::Return(Some(e)) | Stmt::Expr(e) | Stmt::Value(e) => f(e),
        Stmt::Foreach { iter: ForeachIter::Range { lo, hi, .. }, .. } => {
            f(lo);
            f(hi);
        }
        Stmt::Uninit { .. } | Stmt::Func(_) | Stmt::Break | Stmt::Continue | Stmt::Return(None) | Stmt::Unsafe(_) | Stmt::ConstBlock(_) | Stmt::Block(_) => {}
    }
}

fn stmt_blocks<'a>(s: &'a Stmt, f: &mut dyn FnMut(&'a [Spanned<Stmt>])) {
    match s {
        Stmt::If { then_block, else_block, .. } => {
            f(then_block);
            else_block.iter().for_each(|b| f(b));
        }
        Stmt::While { body, .. } | Stmt::DoWhile { body, .. } | Stmt::Foreach { body, .. } => f(body),
        Stmt::For { init, step, body, .. } => {
            f(init);
            f(step);
            f(body);
        }
        Stmt::Match { arms, .. } => arms.iter().for_each(|a| f(&a.body)),
        Stmt::Unsafe(b) | Stmt::Block(b) => f(b),
        _ => {}
    }
}

/// The bodies of the arms of every `match` with a value in the expressions of a statement
/// (not in lambdas, and not those inside the bodies).
pub(crate) fn arm_bodies<'a>(s: &'a Stmt, f: &mut dyn FnMut(&'a Block)) {
    fn look<'a>(e: &'a Spanned<Expr>, f: &mut dyn FnMut(&'a Block)) {
        children(&e.0).into_iter().for_each(|c| look(c, f));
        if let Expr::Match { arms, .. } = &e.0 {
            arms.iter().for_each(|a| f(&a.body));
        }
    }
    stmt_exprs(s, &mut |e| look(e, f));
}

/// Every expression in `e`, also in lambdas.
fn walk_expr(e: &Spanned<Expr>, f: &mut dyn FnMut(&Spanned<Expr>), g: &mut dyn FnMut(&Stmt)) {
    f(e);
    if let Expr::Lambda(l) = &e.0 {
        walk_block(&l.body, f, g);
    }
    if let Expr::Match { arms, .. } = &e.0 {
        arms.iter().for_each(|a| walk_block(&a.body, f, g));
    }
    for c in children(&e.0) {
        walk_expr(c, f, g);
    }
}

fn walk_block(b: &[Spanned<Stmt>], f: &mut dyn FnMut(&Spanned<Expr>), g: &mut dyn FnMut(&Stmt)) {
    for (s, _) in b {
        g(s);
        let mut es = Vec::new();
        stmt_exprs(s, &mut |e| es.push(e));
        es.into_iter().for_each(|e| walk_expr(e, f, g));
        let mut bs = Vec::new();
        stmt_blocks(s, &mut |b| bs.push(b));
        bs.into_iter().for_each(|b| walk_block(b, f, g));
    }
}

/// Reads only variables and their fields.
fn simple(e: &Spanned<Expr>) -> bool {
    match &e.0 {
        Expr::Var(_) | Expr::Int(_) => true,
        Expr::MutRef(p) => p.path.iter().all(|s| matches!(s, Seg::Field(_))),
        Expr::Field { base: x, .. } | Expr::Cast { inner: x, .. } => simple(x),
        Expr::Binary(a, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div, b) => simple(a) && simple(b),
        _ => false,
    }
}

/// Whether every variable in a simple expression is known.
fn root_known(e: &Spanned<Expr>, known: &dyn Fn(&str) -> bool) -> bool {
    let mut all = true;
    walk_expr(e, &mut |e| match &e.0 {
        Expr::Var(n) => all &= known(n),
        Expr::MutRef(p) => all &= known(&p.root.0),
        _ => {}
    }, &mut |_| {});
    all
}

fn mentions(e: &Spanned<Expr>, name: &str) -> bool {
    let mut found = false;
    walk_expr(e, &mut |e| found |= matches!(&e.0, Expr::Var(n) if n == name), &mut |_| {});
    found
}

/// The comparisons of a variable with a simple value in `a && b`: the variable, the
/// value, and whether the variable is below it.
fn compared<'a>(e: &'a Spanned<Expr>, out: &mut Vec<(&'a str, &'a Spanned<Expr>, bool)>) {
    let Expr::Binary(a, op, b) = &e.0 else { return };
    let below = match op {
        BinOp::And => {
            compared(a, out);
            return compared(b, out);
        }
        BinOp::Lt | BinOp::Le => true,
        BinOp::Gt | BinOp::Ge => false,
        BinOp::Ne => {
            if let (Expr::Var(x), true) = (&a.0, simple(b)) {
                out.extend([(x.as_str(), &**b, true), (x.as_str(), &**b, false)]);
            }
            return;
        }
        _ => return,
    };
    if let (Expr::Var(x), true) = (&a.0, simple(b)) {
        out.push((x, b, below));
    }
    if let (Expr::Var(x), true) = (&b.0, simple(a)) {
        out.push((x, a, !below));
    }
}

// ----- small terms ------------------------------------------------------------

fn not(c: &str) -> String {
    match c {
        "true" => "false".into(),
        "false" => "true".into(),
        _ => format!("(not {c})"),
    }
}

fn number(n: i128) -> String {
    if n < 0 { format!("(- {})", n.unsigned_abs()) } else { n.to_string() }
}

/// The smallest and the biggest number of a type.
fn bounds(t: Type) -> (String, String) {
    if t.is_signed_int() {
        let (lo, hi) = t.signed_bounds();
        (number(lo), hi.to_string())
    } else {
        ("0".into(), t.unsigned_max().to_string())
    }
}

fn in_range(t: &str, ty: Type) -> String {
    let (lo, hi) = bounds(ty);
    format!("(and (<= {lo} {t}) (<= {t} {hi}))")
}

/// A type both values have: `i32[]` for `i32[]` and `i32[3]`.
fn widest(a: Type, b: Type) -> Type {
    match (a, b) {
        (Type::Slice(_), Type::Array(_)) => a,
        (Type::Array(_), Type::Slice(_)) => b,
        (Type::Array(_), Type::Array(_)) => a.elem().map_or(Type::Unknown, types::intern_slice),
        _ if sort(a) == "V" => Type::Unknown,
        _ => a,
    }
}

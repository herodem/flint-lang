//! The heap of the interpreter (`std::alloc`), and the ownership of values:
//! cleaning them up (`Drop`) and copying them (`Clone`).
//!
//! There is no real memory: a heap block is a slot with the places, and the
//! interpreter counts what is allocated and freed. When the program ends,
//! blocks that were never freed are reported as leaks.

use super::*;

/// Settings of the simulated heap (from `flint run`).
#[derive(Debug, Clone, Default, Copy)]
pub struct HeapOptions {
    /// Print the numbers of allocations and frees when the program ends.
    pub stats: bool,
    /// At most this many bytes may be allocated at once (`--heap-limit`).
    pub limit: Option<u64>,
}

/// Memory from `std::alloc`: an array of places in a slot; pointers into it are
/// ordinary pointers to elements of an array.
struct Raw {
    data: Slot,
    count: usize,
    /// Bytes of one place, when the type is known.
    elem: Option<u64>,
}

pub(super) struct Heap {
    /// By the address of the slot.
    raw: HashMap<usize, Raw>,
    allocs: u64,
    frees: u64,
    grows: u64,
    bytes: u64,
    peak: u64,
    options: HeapOptions,
}

impl Heap {
    pub fn new(options: HeapOptions) -> Heap {
        Heap { raw: HashMap::default(), allocs: 0, frees: 0, grows: 0, bytes: 0, peak: 0, options }
    }

    /// Takes `n` more bytes; `false` when the heap limit would be exceeded.
    fn reserve(&mut self, n: u64) -> bool {
        if let Some(limit) = self.options.limit {
            if self.bytes + n > limit {
                return false;
            }
        }
        self.bytes += n;
        self.peak = self.peak.max(self.bytes);
        true
    }

    /// Memory for `count` values without a value yet; `None` when the heap is full.
    fn raw_alloc(&mut self, count: usize, elem: Option<u64>) -> Option<Slot> {
        // A program cannot have more memory than this; do not even try.
        if count as u64 > 1 << 32 || !self.reserve(count as u64 * elem.unwrap_or(8)) {
            return None;
        }
        self.allocs += 1;
        let data = slot(Value::Array(vec![Value::Void; count]));
        self.raw.insert(Rc::as_ptr(&data) as usize, Raw { data: data.clone(), count, elem });
        Some(data)
    }

    /// When the program ends: leaks, and the numbers with `--heap-stats`.
    /// `kept`: blocks that still belong to a `static` (never freed, like in Rust).
    /// `leaks`: whether to look for leaks at all.
    pub fn report(&self, kept: &HashSet<u64>, leaks: bool) {
        let lost: Vec<&Raw> = self.raw.iter().filter(|(k, _)| !kept.contains(&(**k as u64))).map(|(_, b)| b).collect();
        if leaks && !lost.is_empty() {
            // The size of a place whose type is not known is taken from a value in it.
            let size = |b: &Raw| {
                b.elem.unwrap_or_else(|| match &*b.data.borrow() {
                    Value::Array(items) => items.iter().find(|v| !matches!(v, Value::Void)).map_or(8, size_of),
                    _ => 8,
                })
            };
            let bytes: u64 = lost.iter().map(|b| b.count as u64 * size(b)).sum();
            eprintln!("warning: memory leak: {} heap block(s) ({bytes} bytes) were never freed", lost.len());
        }
        if self.options.stats {
            eprintln!(
                "heap: {} allocation(s), {} free(s), {} grow(s), at most {} bytes at once",
                self.allocs, self.frees, self.grows, self.peak
            );
        }
    }
}

/// Estimated size in bytes of a value (for `--heap-limit` and the statistics).
fn size_of(v: &Value) -> u64 {
    match v {
        Value::Int(_, t) | Value::UInt(_, t) => int_bits(*t) as u64 / 8,
        Value::Float(_, Type::F32) => 4,
        Value::Float(..) => 8,
        Value::Bool(_) => 1,
        Value::Char(_) => 4,
        Value::Str(_) | Value::Slice(..) => 16,
        Value::Ref(..) | Value::Ptr(_) | Value::Func(_) => 8,
        Value::Struct(_, items) | Value::Tuple(items) | Value::Array(items) => items.iter().map(size_of).sum::<u64>().max(1),
        Value::Enum(_, _, data) => 4 + data.iter().map(size_of).sum::<u64>(),
        Value::Result(_, v) => 4 + size_of(v),
        Value::Void => 0,
    }
}

const STRING: &str = "std::heap::String";
const FIXED_STRING: &str = "std::heapless::String";

pub(super) fn int(v: Value) -> i128 {
    index_value(deref(v))
}

impl Interpreter<'_> {
    /// `alloc<T>`, `realloc<T>`, `dealloc<T>` of std::alloc.
    pub(super) fn alloc_intrinsic(&mut self, name: &str, args: Vec<Value>, elem: Option<u64>, span: &Span) -> RResult<Value> {
        let mut args = args.into_iter().map(deref);
        let mut arg = move || args.next().expect("checker guarantees the arguments");
        let to_ptr = |s: Option<&Slot>| match s {
            Some(s) => Value::Ptr(Ptr::Var { slot: Rc::downgrade(s), path: Vec::new(), index: Some(0), off: 0, name: Rc::from("heap memory"), view: None }),
            None => Value::Ptr(Ptr::Addr(0, elem.unwrap_or(8))),
        };
        if name == "alloc" {
            let count = int(arg()) as usize;
            return Ok(to_ptr(self.heap.borrow_mut().raw_alloc(count, elem).as_ref()));
        }
        // `p` must be what `alloc` gave.
        let Value::Ptr(p) = arg() else { unreachable!("checker guarantees a pointer") };
        let count = int(arg()) as usize;
        let wrong = |msg: String, label: &str| {
            let mut d = runtime_error(span, msg);
            d.label(label);
            d
        };
        let s = match &p {
            Ptr::Var { slot, .. } => match slot.upgrade() {
                Some(s) => s,
                None => return Err(wrong(format!("`{name}`: this heap memory was already given back"), "freed twice")),
            },
            Ptr::Addr(..) => return Err(wrong(format!("`{name}`: the pointer does not come from `alloc`"), "nothing was allocated there")),
        };
        let key = Rc::as_ptr(&s) as usize;
        let at_start = matches!(&p, Ptr::Var { path, index: Some(0), .. } if path.is_empty());
        let mut heap = self.heap.borrow_mut();
        let Some(raw) = heap.raw.get(&key).filter(|_| at_start) else {
            return Err(wrong(format!("`{name}`: the pointer does not come from `alloc`"), "nothing was allocated there"));
        };
        if raw.count != count {
            return Err(wrong(format!("`{name}`: the memory has {} place(s), not {count}", raw.count), "the number of places must be the one it was allocated with"));
        }
        let bytes = raw.elem.unwrap_or(8);
        if name == "dealloc" {
            heap.raw.remove(&key);
            heap.bytes -= count as u64 * bytes;
            heap.frees += 1;
            return Ok(Value::Void);
        }
        let new = int(arg()) as usize;
        let elem = raw.elem;
        heap.bytes -= count as u64 * bytes;
        let Some(data) = heap.raw_alloc(new, elem) else {
            heap.bytes += count as u64 * bytes;
            return Ok(to_ptr(None));
        };
        heap.allocs -= 1;
        heap.grows += 1;
        heap.raw.remove(&key);
        if let (Value::Array(from), Value::Array(to)) = (&mut *s.borrow_mut(), &mut *data.borrow_mut()) {
            for (a, b) in from.iter_mut().zip(to.iter_mut()) {
                *b = std::mem::replace(a, Value::Void);
            }
        }
        Ok(to_ptr(Some(&data)))
    }

    /// The heap blocks a value owns, also through other blocks (`List<Box<T>>`).
    pub(super) fn owned_blocks(&self, v: &Value, out: &mut HashSet<u64>) {
        match v {
            Value::Ptr(Ptr::Var { slot, .. }) => {
                let Some(s) = slot.upgrade() else { return };
                let key = Rc::as_ptr(&s) as usize;
                if self.heap.borrow().raw.contains_key(&key) && out.insert(key as u64) {
                    self.owned_blocks(&s.borrow(), out);
                }
            }
            Value::Struct(_, items) | Value::Tuple(items) | Value::Array(items) | Value::Enum(_, _, items) => {
                for i in items {
                    self.owned_blocks(i, out);
                }
            }
            Value::Result(_, v) => self.owned_blocks(v, out),
            _ => {}
        }
    }

    // ----- ownership: cleaning up and copying -------------------------------

    /// Whether cleaning up the value runs any code (`Drop`) or frees heap memory.
    pub(super) fn needs_drop(&self, v: &Value) -> bool {
        if self.drop_types.is_empty() {
            return false;
        }
        match v {
            Value::Struct(name, _) if self.no_drop.contains(&**name) => self.drop_types.contains(&**name),
            Value::Struct(name, fields) => self.drop_types.contains(&**name) || fields.iter().any(|f| self.needs_drop(f)),
            Value::Tuple(items) | Value::Array(items) | Value::Enum(_, _, items) => items.iter().any(|f| self.needs_drop(f)),
            Value::Result(_, v) => self.needs_drop(v),
            _ => false,
        }
    }

    /// Whether the type of the value has its own `impl Clone`.
    fn clones_itself(&self, v: &Value) -> bool {
        match v {
            Value::Struct(name, _) => self.clone_types.contains(&**name),
            Value::Enum(e, ..) => self.clone_types.contains(&e.name),
            _ => false,
        }
    }

    /// Whether copying the value runs any code (`impl Clone`).
    fn needs_clone(&self, v: &Value) -> bool {
        if self.clone_types.is_empty() {
            return false;
        }
        self.clones_itself(v)
            || match v {
                Value::Struct(name, _) if self.info.unions.contains_key(&**name) => false,
                Value::Struct(_, items) | Value::Tuple(items) | Value::Array(items) | Value::Enum(_, _, items) => items.iter().any(|f| self.needs_clone(f)),
                Value::Result(_, v) => self.needs_clone(v),
                _ => false,
            }
    }

    /// A temporary value lent to a call: it gets a slot that lives until the
    /// end of the statement, and the call gets a borrow of it.
    pub(super) fn lend_temp(&mut self, v: Value) -> Value {
        if matches!(v, Value::Ref(..) | Value::Slice(..)) || !self.needs_drop(&v) {
            return v;
        }
        let s = slot(v);
        self.temps.push(s.clone());
        Value::Ref(s, Vec::new())
    }

    /// A value given to a parameter that only borrows: a borrow of a slot
    /// nobody cleans up (the value belongs to the caller).
    pub(super) fn unowned(&self, v: Value) -> Value {
        if matches!(v, Value::Ref(..) | Value::Slice(..)) || !self.needs_drop(&v) {
            return v;
        }
        Value::Ref(slot(v), Vec::new())
    }

    /// Cleans up the temporaries made since `mark` (the end of a statement).
    pub(super) fn drop_temps(&mut self, mark: usize) -> RResult<()> {
        let mut r = Ok(());
        while self.temps.len() > mark {
            let s = self.temps.pop().unwrap();
            let v = std::mem::replace(&mut *s.borrow_mut(), Value::Void);
            r = r.and(self.drop_value(v, &(0..0)));
        }
        r
    }

    /// Cleans up the values of a scope's variables, the last one first.
    pub(super) fn drop_scope(&mut self, scope: Scope) -> RResult<()> {
        if self.drop_types.is_empty() {
            return Ok(());
        }
        let propagating = self.propagating.take();
        let mut r = Ok(());
        for s in scope.order.into_iter().rev() {
            if !self.needs_drop(&s.borrow()) {
                continue;
            }
            let v = std::mem::replace(&mut *s.borrow_mut(), Value::Void);
            // (Also the others, when one of them panics.)
            r = r.and(self.drop_value(v, &(0..0)));
        }
        self.propagating = propagating;
        r
    }

    /// Cleans up an owned value: `drop` of structs with `impl Drop` (first the
    /// struct, then its fields), heap memory of `Box`, `List`, `String`.
    /// Borrows and empty places are left alone.
    pub(super) fn drop_value(&mut self, v: Value, span: &Span) -> RResult<()> {
        if !self.needs_drop(&v) {
            return Ok(());
        }
        let mut result = Ok(());
        match v {
            Value::Struct(name, fields) => {
                let mut fields = fields;
                if self.drop_types.contains(&*name) {
                    let s = slot(Value::Struct(name.clone(), fields));
                    let key = format!("{name}::drop");
                    let f = *self.funcs.get(key.as_str()).expect("checker guarantees `drop`");
                    let this = Value::Ref(s.clone(), Vec::new());
                    self.next_env = self.env_of_this(&key, &this);
                    let saved = std::mem::take(&mut self.temps);
                    let r = self.call_func(f, Some(this), Vec::new(), span);
                    self.temps = saved;
                    result = r.map(|_| ());
                    let Value::Struct(_, fs) = std::mem::replace(&mut *s.borrow_mut(), Value::Void) else {
                        unreachable!("`drop` keeps the struct")
                    };
                    fields = fs;
                }
                if self.no_drop.contains(&*name) {
                    return result;
                }
                for f in fields {
                    result = result.and(self.drop_value(f, span));
                }
            }
            Value::Tuple(items) | Value::Array(items) | Value::Enum(_, _, items) => {
                for i in items {
                    result = result.and(self.drop_value(i, span));
                }
            }
            Value::Result(_, v) => result = self.drop_value(*v, span),
            _ => {}
        }
        result
    }

    /// `x.copy()`: a value of its own. Heap values get new heap memory.
    pub(super) fn copy_value(&mut self, v: Value, span: &Span) -> RResult<Value> {
        if !self.needs_clone(&v) {
            return Ok(v);
        }
        Ok(match v {
            Value::Struct(..) | Value::Enum(..) if self.clones_itself(&v) => {
                let name = match &v {
                    Value::Struct(n, _) => n.to_string(),
                    Value::Enum(e, ..) => e.name.clone(),
                    _ => unreachable!(),
                };
                let key = format!("{name}::copy");
                let f = *self.funcs.get(key.as_str()).expect("checker guarantees `copy`");
                let this = Value::Ref(slot(v), Vec::new());
                self.next_env = self.env_of_this(&key, &this);
                let saved = std::mem::take(&mut self.temps);
                let r = self.call_func(f, Some(this), Vec::new(), span);
                self.temps = saved;
                r?
            }
            Value::Struct(name, fields) => {
                let mut out = Vec::new();
                for f in fields {
                    out.push(self.copy_value(f, span)?);
                }
                Value::Struct(name, out)
            }
            Value::Tuple(items) => Value::Tuple(self.copy_all(items, span)?),
            Value::Array(items) => Value::Array(self.copy_all(items, span)?),
            Value::Enum(e, i, items) => Value::Enum(e, i, self.copy_all(items, span)?),
            Value::Result(ok, v) => Value::Result(ok, Box::new(self.copy_value(*v, span)?)),
            v => v,
        })
    }

    fn copy_all(&mut self, items: Vec<Value>, span: &Span) -> RResult<Vec<Value>> {
        let mut out = Vec::new();
        for i in items {
            out.push(self.copy_value(i, span)?);
        }
        Ok(out)
    }

    /// Whether a value is a `String` of `std::heap` or `std::heapless`.
    pub(super) fn is_text_value(&self, v: &Value) -> bool {
        matches!(deref(v.clone()), Value::Struct(name, _) if &*name == STRING || &*name == FIXED_STRING)
    }

    /// New text on the heap (`toString()`, `string::format`, `a + b`).
    pub(super) fn new_string(&mut self, text: String, span: &Span) -> RResult<Value> {
        let f = *self.funcs.get(format!("{STRING}::from").as_str()).expect("the checker allows new text only where `String` is");
        self.call_func(f, None, vec![Value::Str(text)], span)
    }

    /// The text of a value with `impl Printable`: its `write` into a `Writer`.
    pub(super) fn write_text(&mut self, v: Value, span: &Span) -> RResult<Value> {
        let buf = slot(Value::Str(String::new()));
        self.call_trait_method(v, "write", vec![Value::Ref(buf.clone(), Vec::new())], span)?;
        let text = std::mem::replace(&mut *buf.borrow_mut(), Value::Void);
        Ok(text)
    }

    /// The text and arguments of `string::format`, `print`, `panic`, `out.format`.
    pub(super) fn format_args(&mut self, args: &[Spanned<Expr>], span: &Span) -> RResult<String> {
        let Value::Str(text) = deref(self.eval(&args[0]).and_then(|v| self.as_text(v))?) else { unreachable!() };
        let mut values = Vec::new();
        for a in &args[1..] {
            let v = self.eval(a)?;
            values.push(self.show(deref(v.clone()), span)?);
            if is_fresh(&a.0) {
                self.drop_value(v, span)?;
            }
        }
        format_values(&text, &values).map_err(|m| runtime_error(&args[0].1, m))
    }

    /// The text of a `String` lent to a `string` parameter: what its `deref` gives.
    pub(super) fn as_text(&mut self, v: Value) -> RResult<Value> {
        if !self.is_text_value(&v) {
            return Ok(v);
        }
        let Value::Struct(name, _) = deref(v.clone()) else { unreachable!("a `String` is a struct") };
        let key = format!("{name}::deref");
        let f = *self.funcs.get(key.as_str()).expect("a `String` has `Deref`");
        let this = self.unowned(v);
        self.next_env = self.env_of_this(&key, &this);
        self.call_func(f, Some(this), Vec::new(), &(0..0))
    }
}

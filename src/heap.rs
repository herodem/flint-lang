//! The heap of the interpreter (`std::heap`): `Box<T>`, `List<T>`, `String`,
//! and the native parts of `std::heapless::String<N>`.
//!
//! There is no real memory: a heap block is a slot with the values, and the
//! interpreter counts what is allocated and freed. When the program ends,
//! blocks that were never freed are reported as leaks.

use super::*;

/// Settings of the simulated heap (from `flint run`).
#[derive(Debug, Clone, Default)]
pub struct HeapOptions {
    /// Print the numbers of allocations and frees when the program ends.
    pub stats: bool,
    /// At most this many bytes may be allocated at once (`--heap-limit`).
    pub limit: Option<u64>,
}

/// One block of heap memory.
pub(super) struct Block {
    /// The values: `Array` with `cap` places (`List`, `Box`), or `Str` (`String`).
    pub data: Slot,
    /// Places in use (`List`) or bytes of text (`String`).
    pub len: usize,
    /// Places (or bytes) the block has room for.
    pub cap: usize,
    /// Bytes of one place (estimated from the first value).
    pub elem: u64,
}

pub(super) struct Heap {
    blocks: HashMap<u64, Block>,
    next: u64,
    allocs: u64,
    frees: u64,
    grows: u64,
    bytes: u64,
    peak: u64,
    options: HeapOptions,
}

impl Heap {
    pub fn new(options: HeapOptions) -> Heap {
        Heap { blocks: HashMap::new(), next: 1, allocs: 0, frees: 0, grows: 0, bytes: 0, peak: 0, options }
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

    /// A new block; `None` when the heap is full.
    fn alloc(&mut self, data: Value, len: usize, cap: usize, elem: u64) -> Option<u64> {
        if !self.reserve(cap as u64 * elem) {
            return None;
        }
        if cap > 0 {
            self.allocs += 1;
        }
        let id = self.next;
        self.next += 1;
        self.blocks.insert(id, Block { data: slot(data), len, cap, elem });
        Some(id)
    }

    fn free(&mut self, id: u64) -> Option<Block> {
        let b = self.blocks.remove(&id)?;
        self.bytes -= b.cap as u64 * b.elem;
        if b.cap > 0 {
            self.frees += 1;
        }
        Some(b)
    }

    /// Gives block `id` room for `cap` places (a new block in a real heap:
    /// borrows and pointers into the old one are no longer valid).
    fn grow(&mut self, id: u64, cap: usize) -> bool {
        let (old_cap, elem) = {
            let b = &self.blocks[&id];
            (b.cap, b.elem.max(1))
        };
        if !self.reserve((cap - old_cap) as u64 * elem) {
            return false;
        }
        if old_cap == 0 {
            self.allocs += 1;
        } else {
            self.grows += 1;
        }
        let b = self.blocks.get_mut(&id).unwrap();
        b.elem = elem;
        b.cap = cap;
        let mut data = std::mem::replace(&mut *b.data.borrow_mut(), Value::Void);
        if let Value::Array(items) = &mut data {
            items.resize(cap, Value::Void);
        }
        b.data = slot(data);
        true
    }

    /// When the program ends: leaks, and the numbers with `--heap-stats`.
    /// `kept`: blocks that still belong to a `static` (never freed, like in Rust).
    pub fn report(&self, kept: &HashSet<u64>) {
        let leaked: Vec<&Block> = self.blocks.iter().filter(|(id, b)| b.cap > 0 && !kept.contains(id)).map(|(_, b)| b).collect();
        if !leaked.is_empty() {
            let bytes: u64 = leaked.iter().map(|b| b.cap as u64 * b.elem).sum();
            eprintln!(
                "warning: memory leak: {} heap block(s) ({bytes} bytes) were never freed",
                leaked.len()
            );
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

const BOX: &str = "std::heap::Box";
const LIST: &str = "std::heap::List";
const STRING: &str = "std::heap::String";
const FIXED_STRING: &str = "std::heapless::String";

fn handle_struct(name: &str, id: u64) -> Value {
    Value::Struct(Rc::from(name), vec![Value::UInt(id as u128, Type::U64)])
}

fn int(v: Value) -> i128 {
    index_value(deref(v))
}

fn text_of(v: Value) -> String {
    match deref(v) {
        Value::Str(s) => s,
        _ => unreachable!("checker guarantees text"),
    }
}

fn usizev(n: usize) -> Value {
    Value::UInt(n as u128, Type::Usize)
}

impl Interpreter<'_> {
    /// The heap blocks a value owns, also through other blocks (`List<Box<T>>`).
    pub(super) fn owned_blocks(&self, v: &Value, out: &mut HashSet<u64>) {
        match v {
            Value::Struct(name, fields) if self.is_heap_type(name) => {
                let id = handle(fields);
                if out.insert(id) {
                    if let Some(b) = self.heap.blocks.get(&id) {
                        let data = b.data.borrow().clone();
                        self.owned_blocks(&data, out);
                    }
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
            Value::Struct(name, fields) => self.drop_types.contains(&**name) || fields.iter().any(|f| self.needs_drop(f)),
            Value::Tuple(items) | Value::Array(items) | Value::Enum(_, _, items) => items.iter().any(|f| self.needs_drop(f)),
            Value::Result(_, v) => self.needs_drop(v),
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
        while self.temps.len() > mark {
            let s = self.temps.pop().unwrap();
            let v = std::mem::replace(&mut *s.borrow_mut(), Value::Void);
            self.drop_value(v, &(0..0))?;
        }
        Ok(())
    }

    /// Cleans up the values of a scope's variables, the last one first.
    pub(super) fn drop_scope(&mut self, scope: Scope) -> RResult<()> {
        if self.drop_types.is_empty() {
            return Ok(());
        }
        let propagating = self.propagating.take();
        for s in scope.order.into_iter().rev() {
            if !self.needs_drop(&s.borrow()) {
                continue;
            }
            let v = std::mem::replace(&mut *s.borrow_mut(), Value::Void);
            if let Err(e) = self.drop_value(v, &(0..0)) {
                return Err(e);
            }
        }
        self.propagating = propagating;
        Ok(())
    }

    /// Cleans up an owned value: `drop` of structs with `impl Drop` (first the
    /// struct, then its fields), heap memory of `Box`, `List`, `String`.
    /// Borrows and empty places are left alone.
    pub(super) fn drop_value(&mut self, v: Value, span: &Span) -> RResult<()> {
        if !self.needs_drop(&v) {
            return Ok(());
        }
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
                    r?;
                    let Value::Struct(_, fs) = std::mem::replace(&mut *s.borrow_mut(), Value::Void) else {
                        unreachable!("`drop` keeps the struct")
                    };
                    fields = fs;
                    if self.is_heap_type(&name) {
                        return Ok(());
                    }
                }
                for f in fields {
                    self.drop_value(f, span)?;
                }
            }
            Value::Tuple(items) | Value::Array(items) | Value::Enum(_, _, items) => {
                for i in items {
                    self.drop_value(i, span)?;
                }
            }
            Value::Result(_, v) => self.drop_value(*v, span)?,
            _ => {}
        }
        Ok(())
    }

    fn is_heap_type(&self, name: &str) -> bool {
        matches!(name, BOX | LIST | STRING)
    }

    /// `x.copy()`: a value of its own. Heap values get new heap memory.
    pub(super) fn copy_value(&mut self, v: Value, span: &Span) -> RResult<Value> {
        if !self.needs_drop(&v) {
            return Ok(v);
        }
        Ok(match v {
            Value::Struct(name, fields) if self.is_heap_type(&name) => self.copy_heap(&name, &fields, span)?,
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

    fn copy_heap(&mut self, name: &str, fields: &[Value], span: &Span) -> RResult<Value> {
        let id = handle(fields);
        let (data, len, elem) = {
            let b = self.block(id, span)?;
            let data = b.data.borrow().clone();
            (data, b.len, b.elem)
        };
        let data = match data {
            Value::Array(items) => {
                let mut out = Vec::new();
                for v in items.into_iter().take(len) {
                    out.push(self.copy_value(v, span)?);
                }
                Value::Array(out)
            }
            Value::Str(s) => Value::Str(s),
            _ => unreachable!("a heap block holds values or text"),
        };
        let new_cap = if name == BOX { 1 } else { len };
        match self.heap.alloc(data, len, new_cap, elem) {
            Some(id) => Ok(handle_struct(name, id)),
            None => Err(self.out_of_memory(span, (new_cap as u64 * elem).max(1))),
        }
    }

    /// Whether a value is a `String` of `std::heap` or `std::heapless`.
    pub(super) fn is_text_value(&self, v: &Value) -> bool {
        matches!(deref(v.clone()), Value::Struct(name, _) if &*name == STRING || &*name == FIXED_STRING)
    }

    /// New text on the heap (`toString()`, `string::format`, `a + b`).
    pub(super) fn new_string(&mut self, text: String, span: &Span) -> RResult<Value> {
        let n = text.len();
        match self.heap.alloc(Value::Str(text), n, n, 1) {
            Some(id) => Ok(handle_struct(STRING, id)),
            None => Err(self.out_of_memory(span, n as u64)),
        }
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
        let Value::Str(text) = deref(self.eval(&args[0]).map(|v| self.as_text(v))?) else { unreachable!() };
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

    /// The text of a `String` lent to a `string` parameter.
    pub(super) fn as_text(&self, v: Value) -> Value {
        let inner = deref(v.clone());
        match &inner {
            Value::Struct(name, fields) if &**name == STRING => match self.heap.blocks.get(&handle(fields)) {
                Some(b) => b.data.borrow().clone(),
                None => v,
            },
            Value::Struct(name, fields) if &**name == FIXED_STRING => Value::Str(fixed_text(fields)),
            _ => v,
        }
    }

    // ----- the heap ----------------------------------------------------------

    fn block(&self, id: u64, span: &Span) -> RResult<&Block> {
        self.heap
            .blocks
            .get(&id)
            .ok_or_else(|| runtime_error(span, "this heap memory was already freed"))
    }

    fn out_of_memory(&self, span: &Span, bytes: u64) -> Diag {
        let mut d = runtime_error(span, format!("panic: out of memory (could not allocate {bytes} more bytes)"));
        let limit = self.heap.options.limit.unwrap_or(0);
        d.label(format!("the heap is full: {} of {limit} bytes are in use (`--heap-limit`)", self.heap.bytes));
        d.help("use the `try...` variant (`tryPush`, `Box::tryNew`, `tryAppend`) to handle a full heap without stopping");
        d
    }

    fn some(&self, v: Option<Value>) -> Value {
        let e = self.enums["Option"].clone();
        match v {
            Some(v) => {
                let i = e.variant("Some");
                Value::Enum(e, i, vec![v])
            }
            None => {
                let i = e.variant("None");
                Value::Enum(e, i, Vec::new())
            }
        }
    }

    /// Makes room for one more place in list `id`; `false` when the heap is full.
    fn list_room(&mut self, id: u64, v: &Value) -> bool {
        let b = self.heap.blocks.get_mut(&id).unwrap();
        if b.elem == 0 {
            b.elem = size_of(v).max(1);
        }
        if b.len < b.cap {
            return true;
        }
        let cap = (b.cap * 2).max(4);
        self.heap.grow(id, cap)
    }

    fn list_insert(&mut self, id: u64, index: usize, v: Value) {
        let b = &self.heap.blocks.get_mut(&id).unwrap();
        let mut data = b.data.borrow_mut();
        let Value::Array(items) = &mut *data else { unreachable!() };
        items.insert(index, v);
        items.pop();
        drop(data);
        self.heap.blocks.get_mut(&id).unwrap().len += 1;
    }

    fn string_room(&mut self, id: u64, add: usize) -> bool {
        let b = &self.heap.blocks[&id];
        let need = b.len + add;
        if need <= b.cap {
            return true;
        }
        let cap = need.max(b.cap * 2).max(8);
        let old = b.cap;
        if !self.heap.reserve((cap - old) as u64) {
            return false;
        }
        if old == 0 {
            self.heap.allocs += 1;
        } else {
            self.heap.grows += 1;
        }
        let b = self.heap.blocks.get_mut(&id).unwrap();
        b.cap = cap;
        b.elem = 1;
        true
    }

    /// The `extern` methods of the standard library.
    pub(super) fn native(&mut self, name: &str, this: Option<Value>, args: Vec<Value>, span: &Span) -> RResult<Value> {
        let mut args = args.into_iter();
        let mut arg = move || args.next().expect("checker guarantees the arguments");
        let this_fields = || match this.as_ref().map(|t| deref(t.clone())) {
            Some(Value::Struct(_, fields)) => fields,
            _ => unreachable!("checker guarantees `this`"),
        };
        let (ty, method) = name.rsplit_once("::").expect("`Type::method`");
        match (ty, method) {
            // ----- Box<T> -----
            (BOX, "new") | (BOX, "tryNew") => {
                let v = deref(arg());
                let size = size_of(&v).max(1);
                match self.heap.alloc(Value::Array(vec![v.clone()]), 1, 1, size) {
                    Some(id) if method == "new" => Ok(handle_struct(BOX, id)),
                    Some(id) => Ok(Value::Result(true, Box::new(handle_struct(BOX, id)))),
                    None if method == "new" => Err(self.out_of_memory(span, size)),
                    None => Ok(Value::Result(false, Box::new(v))),
                }
            }
            (BOX, "get") | (BOX, "getMut") => {
                let b = self.block(handle(&this_fields()), span)?;
                Ok(Value::Ref(b.data.clone(), vec![0]))
            }
            (BOX, "set") => {
                let v = deref(arg());
                let data = self.block(handle(&this_fields()), span)?.data.clone();
                let old = std::mem::replace(at_mut(&mut data.borrow_mut(), &[0]), v);
                self.drop_value(old, span)?;
                Ok(Value::Void)
            }
            (BOX, "take") => {
                let b = self.heap.free(handle(&this_fields())).ok_or_else(|| runtime_error(span, "this heap memory was already freed"))?;
                let v = std::mem::replace(at_mut(&mut b.data.borrow_mut(), &[0]), Value::Void);
                Ok(v)
            }
            (BOX, "drop") => {
                let b = self.heap.free(handle(&this_fields())).ok_or_else(|| runtime_error(span, "heap memory freed twice"))?;
                let v = std::mem::replace(at_mut(&mut b.data.borrow_mut(), &[0]), Value::Void);
                self.drop_value(v, span)?;
                Ok(Value::Void)
            }

            // ----- List<T> -----
            (LIST, "new") | (LIST, "withCapacity") => {
                let cap = if method == "new" { 0 } else { int(arg()).max(0) as usize };
                let elem = if cap > 0 { 8 } else { 0 };
                match self.heap.alloc(Value::Array(vec![Value::Void; cap]), 0, cap, elem) {
                    Some(id) => Ok(handle_struct(LIST, id)),
                    None => Err(self.out_of_memory(span, cap as u64 * 8)),
                }
            }
            (LIST, "capacity") => Ok(usizev(self.block(handle(&this_fields()), span)?.cap)),
            (LIST, "slice") => {
                let b = self.block(handle(&this_fields()), span)?;
                Ok(Value::Slice(b.data.clone(), Vec::new(), 0, b.len))
            }
            (LIST, "push") | (LIST, "tryPush") | (LIST, "insert") | (LIST, "tryInsert") => {
                let id = handle(&this_fields());
                let len = self.block(id, span)?.len;
                let index = if method.ends_with("nsert") || method.ends_with("Insert") {
                    let i = int(arg());
                    if i < 0 || i > len as i128 {
                        let mut d = runtime_error(span, format!("panic: List::{method}: index {i} is out of bounds (length {len})"));
                        d.label("the program stopped here");
                        return Err(d);
                    }
                    i as usize
                } else {
                    len
                };
                let v = deref(arg());
                let trying = method.starts_with("try");
                if !self.list_room(id, &v) {
                    if trying {
                        return Ok(Value::Result(false, Box::new(v)));
                    }
                    let elem = self.heap.blocks[&id].elem;
                    let more = (self.heap.blocks[&id].cap.max(2)) as u64 * elem;
                    return Err(self.out_of_memory(span, more));
                }
                self.list_insert(id, index, v);
                Ok(if trying { Value::Result(true, Box::new(Value::Void)) } else { Value::Void })
            }
            (LIST, "pop") => {
                let id = handle(&this_fields());
                let b = self.heap.blocks.get_mut(&id).ok_or_else(|| runtime_error(span, "this heap memory was already freed"))?;
                if b.len == 0 {
                    return Ok(self.some(None));
                }
                b.len -= 1;
                let i = b.len;
                let v = std::mem::replace(at_mut(&mut b.data.borrow_mut(), &[i]), Value::Void);
                Ok(self.some(Some(v)))
            }
            (LIST, "remove") => {
                let i = int(arg());
                let id = handle(&this_fields());
                let len = self.block(id, span)?.len;
                if i < 0 || i >= len as i128 {
                    let mut d = runtime_error(span, format!("panic: List::remove: index {i} is out of bounds (length {len})"));
                    d.label("the program stopped here");
                    return Err(d);
                }
                let b = self.heap.blocks.get_mut(&id).unwrap();
                b.len -= 1;
                let mut data = b.data.borrow_mut();
                let Value::Array(items) = &mut *data else { unreachable!() };
                let v = items.remove(i as usize);
                items.push(Value::Void);
                Ok(v)
            }
            (LIST, "swapRemove") => {
                let i = int(arg());
                let id = handle(&this_fields());
                let len = self.block(id, span)?.len;
                if i < 0 || i >= len as i128 {
                    let mut d = runtime_error(span, format!("panic: List::swapRemove: index {i} is out of bounds (length {len})"));
                    d.label("the program stopped here");
                    return Err(d);
                }
                let b = self.heap.blocks.get_mut(&id).unwrap();
                b.len -= 1;
                let last = b.len;
                let mut data = b.data.borrow_mut();
                let Value::Array(items) = &mut *data else { unreachable!() };
                items.swap(i as usize, last);
                Ok(std::mem::replace(&mut items[last], Value::Void))
            }
            (LIST, "swap") => {
                let (x, y) = (int(arg()), int(arg()));
                let id = handle(&this_fields());
                let len = self.block(id, span)?.len;
                for i in [x, y] {
                    if i < 0 || i >= len as i128 {
                        let mut d = runtime_error(span, format!("panic: List::swap: index {i} is out of bounds (length {len})"));
                        d.label("the program stopped here");
                        return Err(d);
                    }
                }
                let b = self.heap.blocks.get_mut(&id).unwrap();
                let mut data = b.data.borrow_mut();
                let Value::Array(items) = &mut *data else { unreachable!() };
                items.swap(x as usize, y as usize);
                Ok(Value::Void)
            }
            (LIST, "clear") => {
                let id = handle(&this_fields());
                let items = {
                    let b = self.heap.blocks.get_mut(&id).ok_or_else(|| runtime_error(span, "this heap memory was already freed"))?;
                    let len = b.len;
                    b.len = 0;
                    let mut data = b.data.borrow_mut();
                    let Value::Array(items) = &mut *data else { unreachable!() };
                    items[..len].iter_mut().map(|v| std::mem::replace(v, Value::Void)).collect::<Vec<_>>()
                };
                for v in items {
                    self.drop_value(v, span)?;
                }
                Ok(Value::Void)
            }
            (LIST, "drop") => {
                let b = self.heap.free(handle(&this_fields())).ok_or_else(|| runtime_error(span, "heap memory freed twice"))?;
                let data = std::mem::replace(&mut *b.data.borrow_mut(), Value::Void);
                let Value::Array(items) = data else { unreachable!() };
                for v in items.into_iter().take(b.len) {
                    self.drop_value(v, span)?;
                }
                Ok(Value::Void)
            }

            // ----- String -----
            (STRING, "new") | (STRING, "withCapacity") | (STRING, "from") => {
                let (text, cap) = match method {
                    "new" => (String::new(), 0),
                    "withCapacity" => (String::new(), int(arg()).max(0) as usize),
                    _ => {
                        let t = text_of(arg());
                        let n = t.len();
                        (t, n)
                    }
                };
                let len = text.len();
                match self.heap.alloc(Value::Str(text), len, cap, 1) {
                    Some(id) => Ok(handle_struct(STRING, id)),
                    None => Err(self.out_of_memory(span, cap as u64)),
                }
            }
            (STRING, "append") | (STRING, "tryAppend") => {
                let add = text_of(self.as_text(arg()));
                let id = handle(&this_fields());
                self.block(id, span)?;
                if !self.string_room(id, add.len()) {
                    if method == "tryAppend" {
                        return Ok(Value::Result(false, Box::new(Value::Str("out of memory".into()))));
                    }
                    return Err(self.out_of_memory(span, add.len() as u64));
                }
                let b = self.heap.blocks.get_mut(&id).unwrap();
                b.len += add.len();
                if let Value::Str(s) = &mut *b.data.borrow_mut() {
                    s.push_str(&add);
                }
                Ok(if method == "tryAppend" { Value::Result(true, Box::new(Value::Void)) } else { Value::Void })
            }
            (STRING, "asStr") => Ok(deref(self.as_text(Value::Struct(Rc::from(STRING), this_fields())))),
            (STRING, "len") => Ok(usizev(self.block(handle(&this_fields()), span)?.len)),
            (STRING, "capacity") => Ok(usizev(self.block(handle(&this_fields()), span)?.cap)),
            (STRING, "clear") => {
                let id = handle(&this_fields());
                self.block(id, span)?;
                let b = self.heap.blocks.get_mut(&id).unwrap();
                b.len = 0;
                *b.data.borrow_mut() = Value::Str(String::new());
                Ok(Value::Void)
            }
            (STRING, "toString") => Ok(self.as_text(this.unwrap())),
            (STRING, "equals") => {
                let a = self.as_text(this.unwrap());
                let b = self.as_text(arg());
                Ok(Value::Bool(values_equal(&deref(a), &deref(b))))
            }
            (STRING, "drop") => {
                self.heap.free(handle(&this_fields())).ok_or_else(|| runtime_error(span, "heap memory freed twice"))?;
                Ok(Value::Void)
            }

            // ----- heapless String<N> -----
            (FIXED_STRING, "from") | (FIXED_STRING, "tryFrom") => {
                let n = self.genv.last().and_then(|e| e.get("N")).copied().unwrap_or(0).max(0) as usize;
                let t = text_of(self.as_text(arg()));
                if t.len() > n {
                    if method == "tryFrom" {
                        return Ok(Value::Result(false, Box::new(Value::Str(format!("the text has {} bytes, the string has room for {n}", t.len())))));
                    }
                    let mut d = runtime_error(span, format!("panic: String::from: the text has {} bytes, but the string has room for only {n}", t.len()));
                    d.label("the program stopped here");
                    d.help("use a larger capacity `String<N>`, or `String::tryFrom(text)`, which gives a `Result`");
                    return Err(d);
                }
                let mut bytes = vec![Value::UInt(0, Type::U8); n];
                for (i, b) in t.bytes().enumerate() {
                    bytes[i] = Value::UInt(b as u128, Type::U8);
                }
                let v = Value::Struct(Rc::from(FIXED_STRING), vec![Value::Array(bytes), usizev(t.len())]);
                Ok(if method == "tryFrom" { Value::Result(true, Box::new(v)) } else { v })
            }
            (FIXED_STRING, "append") | (FIXED_STRING, "tryAppend") => {
                let add = text_of(self.as_text(arg()));
                let Some(Value::Ref(s, path)) = this else { unreachable!("`mut this` is a borrow") };
                let mut data = s.borrow_mut();
                let Value::Struct(_, fields) = at_mut(&mut data, &path) else { unreachable!() };
                let count = int(fields[1].clone()) as usize;
                let Value::Array(bytes) = &mut fields[0] else { unreachable!() };
                let n = bytes.len();
                if count + add.len() > n {
                    if method == "tryAppend" {
                        return Ok(Value::Result(false, Box::new(Value::Str("the string is full".into()))));
                    }
                    let mut d = runtime_error(span, format!("panic: String::append: {} more bytes do not fit (length {count}, capacity {n})", add.len()));
                    d.label("the program stopped here");
                    d.help("use `tryAppend(text)`, which gives a `Result`, or a larger capacity `String<N>`");
                    return Err(d);
                }
                for (i, b) in add.bytes().enumerate() {
                    bytes[count + i] = Value::UInt(b as u128, Type::U8);
                }
                fields[1] = usizev(count + add.len());
                Ok(if method == "tryAppend" { Value::Result(true, Box::new(Value::Void)) } else { Value::Void })
            }
            (FIXED_STRING, "toString") => Ok(Value::Str(fixed_text(&this_fields()))),
            (STRING, "cText") | (STRING, "fromC") => Err(runtime_error(
                span,
                format!("`String::{method}` works only in a native program (`flint run` without `--interp`, or `flint build`)"),
            )),
            _ => Err(runtime_error(span, format!("internal error: no built-in method `{name}`"))),
        }
    }
}

/// The block number stored in a `Box`, `List` or `String`.
fn handle(fields: &[Value]) -> u64 {
    match fields.first().map(|v| deref(v.clone())) {
        Some(Value::UInt(id, _)) => id as u64,
        _ => unreachable!("a heap value holds its block number"),
    }
}

/// The text of a `std::heapless::String<N>` (fields: `u8[N] bytes`, `i32 count`).
fn fixed_text(fields: &[Value]) -> String {
    let count = int(fields[1].clone()).max(0) as usize;
    let Value::Array(bytes) = deref(fields[0].clone()) else { unreachable!() };
    let raw: Vec<u8> = bytes.iter().take(count).map(|b| int(b.clone()) as u8).collect();
    String::from_utf8_lossy(&raw).into_owned()
}

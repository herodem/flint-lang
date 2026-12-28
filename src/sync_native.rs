//! The atomic functions of std::core (`atomicLoad(p, order)`...) in the
//! native compiler: LLVM atomic instructions (`load atomic`, `store atomic`,
//! `atomicrmw`, `cmpxchg`). LLVM turns them into the processor's own
//! instructions, or into calls of `__atomic_*` functions where it has none.
//! Values that are not a single number, `bool`, pointer or enum without data
//! (e.g. a `copy struct`) are changed under a short lock of the runtime
//! (`flint_atomic_lock`), like C++ does for large `std::atomic<T>`.

use super::*;

impl Ctx {
    /// The integer the value is handled as by atomic instructions (`i8` ... `i64`),
    /// or `None` when it needs the lock.
    fn atomic_int(&self, t: &Ty) -> Option<u32> {
        match t {
            Ty::Int(b, _) if *b <= 64 => Some(*b),
            Ty::Bool => Some(8),
            Ty::F32 => Some(32),
            Ty::F64 | Ty::Ptr(_) => Some(64),
            Ty::Enum(..) => {
                let (tag, vs) = self.layout(t);
                match tag {
                    Ty::Int(b, _) if b <= 64 && vs.iter().all(|v| v.fields.is_empty()) => Some(b),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

/// The memory orders of `Ordering` in the order of its variants, as LLVM names them.
const ORDERS: [&str; 5] = ["monotonic", "acquire", "release", "acq_rel", "seq_cst"];

impl Gen<'_> {
    /// `atomicLoad(p, order)`, `atomicAdd(p, 1, order)`... of std::core.
    pub(super) fn atomic_intrinsic(&mut self, name: &str, args: &[Spanned<Expr>], span: &Span) -> R<(String, Ty)> {
        let Some(Ty::Ptr(t)) = args.first().and_then(|a| self.static_ty(a)) else { return self.fail(span, "this atomic operation") };
        let t = *t;
        // Like Rust's atomic intrinsics: only built-in numbers (`atomicAdd`,
        // `atomicSub`) and integers / `bool` (`atomicAnd`...); checked once the type is known.
        let fits = match name {
            "atomicAdd" | "atomicSub" => matches!(t, Ty::Int(..) | Ty::F32 | Ty::F64),
            "atomicAnd" | "atomicOr" | "atomicXor" => matches!(t, Ty::Int(..) | Ty::Bool),
            _ => true,
        };
        if !fits {
            let what = match &t { Ty::Struct(n) => n.clone(), other => format!("{other:?}") };
            let mut d = Diag::new(span.clone(), format!("`{name}` works only on built-in numbers and `bool`, not on `{what}`"));
            d.label("the operation has no processor instruction for this type");
            self.errs.push(d);
            return Err(());
        }
        let (a, _) = self.expr(&args[0])?;
        let has_order = name != "atomicIsLockFree";
        let middle = &args[1..args.len() - usize::from(has_order)];
        let mut vals = Vec::new();
        for arg in middle {
            let (v, _) = self.expr_with(arg, Some(t.clone()))?;
            vals.push(v);
        }
        let Some(bits) = self.ctx.atomic_int(&t) else {
            if has_order {
                self.expr(args.last().unwrap())?;
            }
            return self.locked_atomic(&a, &t, name, &vals, span);
        };
        if !has_order {
            return Ok(("true".into(), Ty::Bool));
        }
        let last = args.last().unwrap();
        // LLVM needs the order while compiling: a written-out order is used
        // directly, a computed one (the parameter of `Atomic::load`) chooses
        // one of five instructions (after inlining LLVM keeps only one).
        if let Some(o) = ordering_literal(&last.0) {
            let i = ["Relaxed", "Acquire", "Release", "AcqRel", "SeqCst"].iter().position(|x| *x == o).unwrap();
            return self.atomic_op(&a, &t, bits, name, &vals, ORDERS[i], span);
        }
        let (ov, ot) = self.expr(last)?;
        let (tag_t, _) = self.ctx.layout(&ot);
        let tl = self.ll(&tag_t);
        let tag = self.tmp();
        self.emit(&format!("{tag} = load {tl}, ptr {ov}"));
        let rt = match name {
            "atomicStore" => Ty::Void,
            "atomicCompareExchange" => Ty::Result(Box::new(t.clone()), Box::new(t.clone())),
            _ => t.clone(),
        };
        let slot = (rt != Ty::Void).then(|| self.alloca(&rt, "atomic_result"));
        let end = self.new_label("order_end");
        let labels: Vec<String> = ORDERS.iter().map(|o| self.new_label(&format!("order_{o}"))).collect();
        let cases: Vec<String> = labels.iter().enumerate().take(4).map(|(i, l)| format!("{tl} {i}, label %{l}")).collect();
        self.term(&format!("switch {tl} {tag}, label %{} [ {} ]", labels[4], cases.join(" ")));
        for (i, l) in labels.iter().enumerate() {
            self.start(l);
            let (v, _) = self.atomic_op(&a, &t, bits, name, &vals, ORDERS[i], span)?;
            if let Some(slot) = &slot {
                self.store(slot, &v, &rt);
            }
            self.br(&end);
        }
        self.start(&end);
        match slot {
            Some(slot) if rt.is_mem() => Ok((slot, rt)),
            Some(slot) => {
                let v = self.load(&slot, &rt);
                Ok((v, rt))
            }
            None => Ok(("0".into(), Ty::Void)),
        }
    }

    /// One atomic instruction on the value at `a` with the LLVM memory order `order`.
    #[allow(clippy::too_many_arguments)]
    fn atomic_op(&mut self, a: &str, t: &Ty, bits: u32, name: &str, vals: &[String], order: &str, span: &Span) -> R<(String, Ty)> {
        // A load cannot release and a store cannot acquire (Rust panics):
        // such an order is done as `seq_cst`, which includes it.
        let order = match (name, order) {
            ("atomicLoad", "release" | "acq_rel") | ("atomicStore", "acquire" | "acq_rel") => "seq_cst",
            _ => order,
        };
        let fail_order = match order {
            "acq_rel" => "acquire",
            "release" => "monotonic",
            o => o,
        };
        let t = t.clone();
        let it = format!("i{bits}");
        let align = (bits / 8).max(1);
        match name {
            "atomicLoad" => {
                let r = self.tmp();
                self.emit(&format!("{r} = load atomic {it}, ptr {a} {order}, align {align}"));
                Ok((self.from_bits(&r, &it, &t), t))
            }
            "atomicStore" => {
                let v = self.to_bits(&vals[0], &it, &t);
                self.emit(&format!("store atomic {it} {v}, ptr {a} {order}, align {align}"));
                Ok(("0".into(), Ty::Void))
            }
            "atomicCompareExchange" => {
                let (e, d) = (self.to_bits(&vals[0], &it, &t), self.to_bits(&vals[1], &it, &t));
                let (pair, old, ok) = (self.tmp(), self.tmp(), self.tmp());
                self.emit(&format!("{pair} = cmpxchg ptr {a}, {it} {e}, {it} {d} {order} {fail_order}, align {align}"));
                self.emit(&format!("{old} = extractvalue {{ {it}, i1 }} {pair}, 0"));
                self.emit(&format!("{ok} = extractvalue {{ {it}, i1 }} {pair}, 1"));
                let old = self.from_bits(&old, &it, &t);
                let rt = Ty::Result(Box::new(t.clone()), Box::new(t.clone()));
                let res = self.alloca(&rt, "exchanged");
                let (yes, no, end) = (self.new_label("xchg_ok"), self.new_label("xchg_err"), self.new_label("xchg_end"));
                self.term(&format!("br i1 {ok}, label %{yes}, label %{no}"));
                self.start(&yes);
                self.write_variant(&res, &rt, "Ok", &[(old.clone(), t.clone())]);
                self.br(&end);
                self.start(&no);
                self.write_variant(&res, &rt, "Err", &[(old, t.clone())]);
                self.br(&end);
                self.start(&end);
                Ok((res, rt))
            }
            _ => {
                let op = match (name, &t) {
                    ("atomicSwap", _) => "xchg",
                    ("atomicAdd", Ty::F32 | Ty::F64) => "fadd",
                    ("atomicSub", Ty::F32 | Ty::F64) => "fsub",
                    ("atomicAdd", Ty::Int(..)) => "add",
                    ("atomicSub", Ty::Int(..)) => "sub",
                    ("atomicAnd", Ty::Int(..) | Ty::Bool) => "and",
                    ("atomicOr", Ty::Int(..) | Ty::Bool) => "or",
                    ("atomicXor", Ty::Int(..) | Ty::Bool) => "xor",
                    _ => return self.fail(span, "this atomic operation on this type"),
                };
                let r = self.tmp();
                if matches!(t, Ty::F32 | Ty::F64) && op != "xchg" {
                    // `fadd`/`fsub` work on the float itself.
                    let ft = self.ll(&t);
                    self.emit(&format!("{r} = atomicrmw {op} ptr {a}, {ft} {} {order}, align {align}", vals[0]));
                    return Ok((r, t));
                }
                let v = self.to_bits(&vals[0], &it, &t);
                self.emit(&format!("{r} = atomicrmw {op} ptr {a}, {it} {v} {order}, align {align}"));
                Ok((self.from_bits(&r, &it, &t), t))
            }
        }
    }

    /// A value as the integer the atomic instructions use (through memory, so any type works).
    fn to_bits(&mut self, v: &str, it: &str, t: &Ty) -> String {
        let p = if t.is_mem() {
            v.to_string()
        } else {
            let p = self.alloca(&Ty::Int(64, super::Sg::U), "bits");
            self.emit(&format!("store i64 0, ptr {p}"));
            self.store(&p, v, t);
            p
        };
        let r = self.tmp();
        self.emit(&format!("{r} = load {it}, ptr {p}"));
        r
    }

    /// The integer of an atomic instruction as a value of type `t`.
    fn from_bits(&mut self, r: &str, it: &str, t: &Ty) -> String {
        let p = self.alloca(&Ty::Int(64, super::Sg::U), "bits");
        self.emit(&format!("store {it} {r}, ptr {p}"));
        if t.is_mem() {
            let c = self.alloca(t, "atomic");
            self.copy_mem(&c, &p, t);
            return c;
        }
        self.load(&p, t)
    }

    /// Atomic operations on a `T` without atomic instructions: under the runtime's lock.
    fn locked_atomic(&mut self, a: &str, t: &Ty, method: &str, vals: &[String], span: &Span) -> R<(String, Ty)> {
        if method == "atomicIsLockFree" {
            return Ok(("false".into(), Ty::Bool));
        }
        self.rt("declare void @flint_atomic_lock()");
        self.rt("declare void @flint_atomic_unlock()");
        self.emit("call void @flint_atomic_lock()");
        let old = self.alloca(t, "atomic");
        self.copy_mem(&old, a, t);
        let result = match method {
            "atomicLoad" => Ok((old, t.clone())),
            "atomicStore" | "atomicSwap" => {
                self.copy_mem(a, &vals[0], t);
                Ok(if method == "atomicStore" { ("0".into(), Ty::Void) } else { (old, t.clone()) })
            }
            "atomicCompareExchange" => {
                self.st.decls.insert("declare i32 @memcmp(ptr, ptr, i64)".into());
                let size = self.size_of(t);
                let (c, same) = (self.tmp(), self.tmp());
                self.emit(&format!("{c} = call i32 @memcmp(ptr {old}, ptr {}, i64 {size})", vals[0]));
                self.emit(&format!("{same} = icmp eq i32 {c}, 0"));
                let rt = Ty::Result(Box::new(t.clone()), Box::new(t.clone()));
                let res = self.alloca(&rt, "exchanged");
                let (yes, no, end) = (self.new_label("xchg_ok"), self.new_label("xchg_err"), self.new_label("xchg_end"));
                self.term(&format!("br i1 {same}, label %{yes}, label %{no}"));
                self.start(&yes);
                self.copy_mem(a, &vals[1], t);
                self.write_variant(&res, &rt, "Ok", &[(old.clone(), t.clone())]);
                self.br(&end);
                self.start(&no);
                self.write_variant(&res, &rt, "Err", &[(old, t.clone())]);
                self.br(&end);
                self.start(&end);
                Ok((res, rt))
            }
            _ => {
                self.emit("call void @flint_atomic_unlock()");
                return self.fail(span, "this atomic operation on this type");
            }
        };
        self.emit("call void @flint_atomic_unlock()");
        result
    }
}

/// `Ordering::Acquire` written out: the name of the order.
fn ordering_literal(e: &Expr) -> Option<&str> {
    let Expr::Variant { ty, variant, args: VariantArgs::None, .. } = e else { return None };
    if ty.0 != "Ordering" && !ty.0.ends_with("::Ordering") {
        return None;
    }
    let o = variant.0.as_str();
    ["Relaxed", "Acquire", "Release", "AcqRel", "SeqCst"].contains(&o).then_some(o)
}

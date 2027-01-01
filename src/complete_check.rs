//! What the checker knows at the cursor of `flint complete` (see complete.rs).

use super::*;
use crate::complete::{self, Item, Method};
use crate::repair::MARK;

/// Checks the declarations and the function with the cursor, only to note what is there.
pub fn look(program: &Program) {
    let _ = check_hinted(program, program, true);
}

fn receiver(m: Option<Mode>) -> &'static str {
    match m {
        Some(Mode::Read) => "this",
        Some(Mode::Mut) => "mut this",
        Some(Mode::Own) => "own this",
        None => "",
    }
}

fn result(t: Ty) -> String {
    match t.reference {
        RefKind::None if !t.base.is_copy() && t.base != Type::Void => format!("own {}", t.base),
        RefKind::Mut => format!("mut {}", t.base),
        _ => t.base.to_string(),
    }
}

impl Checker<'_> {
    /// The variables in scope, when `name` is the mark.
    pub(super) fn note_scope(&self, name: &str) {
        if name != MARK {
            return;
        }
        complete::with(|s| {
            if !s.vars.is_empty() {
                return;
            }
            for scope in &self.scopes {
                for &id in scope.values() {
                    let v = &self.vars[id];
                    if v.global.is_none() || !self.is_top_level(id) {
                        s.vars.push((v.name.clone(), v.ty.base.to_string(), v.param.is_some()));
                    }
                }
            }
        });
    }

    /// Fields and methods of a value of the type `t`, when `name` is the mark.
    pub(super) fn note_members(&mut self, t: Type, name: &Spanned<String>) {
        if name.0 != MARK || t == Type::Unknown || complete::with(|s| !s.fields.is_empty() || !s.methods.is_empty()) != Some(false) {
            return;
        }
        let mut fields = Vec::new();
        let mut methods: Vec<Method> = Vec::new();
        let mut cur = t;
        for step in 0..=deref_check::MAX_DEREFS {
            loop {
                cur = match cur {
                    Type::Borrow(b) => crate::types::borrow_info(b).0,
                    _ => match cur.amp() {
                        Some((e, _)) => e,
                        None => break,
                    },
                };
            }
            self.fields_of(cur, name, &mut fields);
            self.methods_of(cur, name, step > 0, &mut methods);
            match self.method_step(cur) {
                Some(n) if n != cur => cur = n,
                _ => break,
            }
        }
        complete::with(|s| {
            s.fields = fields;
            s.methods = methods;
        });
    }

    #[allow(clippy::type_complexity)]
    fn fields_of(&self, t: Type, at: &Spanned<String>, out: &mut Vec<(String, String, Option<(String, String)>)>) {
        match t {
            Type::Struct(sid) => {
                let names: Vec<String> = self.structs.get(&sid).map(|s| s.fields.iter().map(|f| f.0.clone()).collect()).unwrap_or_default();
                for f in names {
                    if !self.hidden_field(sid, &(f.clone(), at.1.clone())) {
                        let ty = self.field_ty(sid, &f).unwrap_or(Ty::unknown());
                        out.push((f.clone(), ty.base.to_string(), Some((self.base_struct_name(sid), f))));
                    }
                }
            }
            Type::Tuple(id) => out.extend(tuple_elems(id).iter().enumerate().map(|(i, t)| (i.to_string(), t.to_string(), None))),
            Type::Array(_) | Type::Slice(_) => out.push(("len".to_string(), "usize".to_string(), None)),
            _ => {}
        }
    }

    fn methods_of(&mut self, t: Type, at: &Spanned<String>, inside: bool, out: &mut Vec<Method>) {
        let mut add = |m: Method| {
            if !out.iter().any(|x| x.name == m.name) {
                out.push(m);
            }
        };
        if let Type::Param(p) = t {
            for b in crate::types::param_bounds(p) {
                let names: Vec<String> = self.traits.get(&b).map(|x| x.methods.iter().filter(|m| m.1.receiver.is_some()).map(|m| m.0.clone()).collect()).unwrap_or_default();
                for n in names {
                    self.bound_choice = Some(b.clone());
                    if let Some(sig) = self.param_method(p, &n, &at.1) {
                        add(Method { owner: b.clone(), name: n, receiver: receiver(sig.receiver), params: sig.params.iter().map(|p| p.param_string()).collect(), ret: result(sig.ret), group: 1 });
                    }
                }
            }
            self.bound_choice = None;
        } else {
            let keys: Vec<usize> = crate::types::keys_and_args(t).into_iter().map(|k| k.0).collect();
            let mut names: Vec<String> = self.methods.iter().filter(|((k, _), m)| keys.contains(k) && m.receiver.is_some()).map(|((_, n), _)| n.clone()).collect();
            names.extend(self.blanket_methods.iter().filter(|(_, (tr, _))| crate::types::blanket_applies(t, tr)).map(|(n, _)| n.clone()));
            names.sort();
            for n in names {
                let name = (n.clone(), at.1.clone());
                if self.hidden_method(t, &name) || n == "drop" && crate::types::has_impl(t, "std::core::Drop") {
                    continue;
                }
                let of_trait = self.method_key(t, &n).and_then(|k| self.method_impl.get(&(k, n.clone()))).is_none_or(|&i| self.impl_traits.get(i).is_some_and(|t| t.is_some()));
                let owner = match self.method_at(t, &n) {
                    Some(_) => self.method_owner(t, &n),
                    None => self.blanket_methods.get(&n).map(|b| b.1.clone()).unwrap_or_default(),
                };
                let group = if self.method_at(t, &n).is_none() { 3 } else if of_trait { 2 } else { 1 };
                let Some(sig) = self.type_method(t, &name, &at.1) else { continue };
                if sig.receiver.is_none() || inside && sig.receiver == Some(Mode::Own) {
                    continue;
                }
                add(Method { owner, name: n, receiver: receiver(sig.receiver), params: sig.params.iter().map(|p| p.param_string()).collect(), ret: result(sig.ret), group });
            }
        }
        // What the compiler gives (see `method_call`).
        let mut built = |name: &str, ret: String, params: &[&str], receiver: &'static str| {
            add(Method { owner: String::new(), name: name.to_string(), receiver, params: params.iter().map(|p| p.to_string()).collect(), ret, group: 2 });
        };
        let own = |t: Type| result(Ty::value(t));
        let result_of = match t {
            Type::Result(id) => Some((result_types(id).0, ["isOk", "isErr"])),
            _ => self.option_inner(t).map(|i| (i, ["isSome", "isNone"])),
        };
        if let Some((inner, asks)) = result_of {
            asks.iter().for_each(|n| built(n, "bool".into(), &[], "this"));
            built("unwrap", own(inner), &[], "own this");
            built("expect", own(inner), &["string message"], "own this");
            built("or", own(inner), &[&format!("{} default", inner)], "own this");
        }
        if t.ptr().is_some() {
            let elem = t.ptr().unwrap().0;
            built("isNull", "bool".into(), &[], "this");
            for n in ["readVolatile", "readUnaligned"] {
                built(n, own(elem), &[], "this");
            }
            if t.ptr().unwrap().1 {
                for n in ["writeVolatile", "writeUnaligned"] {
                    built(n, "void".into(), &[&format!("{elem} value")], "this");
                }
            }
        }
        if inside {
            return;
        }
        if t != Type::Str && !matches!(t, Type::Slice(_) | Type::Void | Type::Writer) && crate::types::not_cloneable(t).is_none() {
            built("copy", own(t), &[], "this");
        }
        if t.is_numeric() || t == Type::Str || t == Type::Char {
            built("compare", "i32".into(), &[&format!("{t} other")], "this");
        }
        if !matches!(t, Type::Struct(_) | Type::Param(_) | Type::Result(_)) && comparable(t) {
            built("equals", "bool".into(), &[&format!("{t} other")], "this");
        }
        if matches!(t, Type::Enum(_)) && crate::types::implements(t, "std::core::Enum") {
            built("index", "usize".into(), &[], "this");
        }
        if t == Type::Writer {
            built("write", "void".into(), &["string text", "args..."], "mut this");
        } else if printable(t) {
            built("toString", "own String".into(), &[], "this");
        }
    }

    /// The variants of the enum in a `match`, when one of its patterns is the mark.
    pub(super) fn note_arms(&self, variants: &[VariantInfo], arms: &[MatchArm]) {
        let written: Vec<&str> = arms.iter().flat_map(|a| &a.pats).map(|p| p.name.0.as_str()).collect();
        if !written.contains(&MARK) {
            return;
        }
        let item = |name: &str, detail: String, insert: String, group: u8| Item { name: name.to_string(), kind: "variant", detail, insert: Some(insert), group, ..Item::default() };
        let mut out: Vec<Item> = Vec::new();
        for v in variants.iter().filter(|v| !written.contains(&v.name.as_str())) {
            let text = variant_example("Option", v);
            let detail = match &v.kind {
                VKind::Unit => v.name.clone(),
                VKind::Tuple(ts) => format!("{}({})", v.name, ts.iter().map(|t| t.base.to_string()).collect::<Vec<_>>().join(", ")),
                VKind::Named(fs) => format!("{} {{ {} }}", v.name, fs.iter().map(|f| format!("{} {}", f.1.base, f.0)).collect::<Vec<_>>().join(", ")),
            };
            // The names of the data can be changed one after another.
            let insert = match &v.kind {
                VKind::Tuple(ts) => {
                    let names: Vec<String> = (0..ts.len()).map(|i| format!("${{{}:{}}}", i + 1, ["a", "b", "c", "d", "e", "f"].get(i).unwrap_or(&"x"))).collect();
                    format!("{}({}) => {{ $0 }}", v.name, names.join(", "))
                }
                _ => format!("{} => {{ $0 }}", text),
            };
            out.push(item(&v.name, detail, insert, 0));
        }
        if !out.is_empty() && !written.contains(&"_") {
            out.push(item("_", "every other case".into(), "_ => { $0 }".into(), 1));
        }
        complete::with(|s| s.arms = out);
    }
}

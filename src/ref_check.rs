//! Borrows written in the type, like Rust's references: `&i32 r = &a;` reads and
//! `&mut i32 r = &mut a;` changes `a` through `*r`. They are values of their own
//! (`Type::Ref`): they can be kept in variables, fields and `Option<&mut i32>`,
//! and `r = &mut b` makes `r` borrow something else. What they borrow is
//! followed like for text (`carries_borrow`). They exist for every type. A struct
//! or a slice can also be borrowed without a type of its own (`mut Player p`,
//! `mut i32[] s`, `q := mut player`); where such a borrow is expected, `&mut Player`
//! and `&mut i32[]` fit (deref coercion). While the program runs, a borrow is a
//! pointer; `&i32[]` is the slice itself (the address of its elements and their
//! count, like Rust's `&[i32]`), so `&s` and `*s` only change the type.

use super::*;
use crate::types::intern_ref;

impl Checker<'_> {
    /// `&T` / `&mut T` as written.
    pub(super) fn resolve_ref(&mut self, te: &TypeExpr, elem: &Spanned<TypeExpr>, mutable: bool, mark: Mode, span: &Span) -> Option<Ty> {
        let t = self.resolve_type(elem, false, false)?;
        if t.is_unknown() {
            return Some(Ty::unknown());
        }
        let base = t.base;
        if mark != Mode::Read {
            let fixed = te.to_string();
            let fixed = fixed.trim_start_matches("own ").strip_prefix("mut ").unwrap_or(fixed.trim_start_matches("own ")).to_string();
            let word = if mark == Mode::Own { "own" } else { "mut" };
            self.err(span, format!("`{word}` before a borrow type `{fixed}` is not allowed here"))
                .help(format!("write `{fixed}`; `mut` in front belongs only to a variable or a parameter (`mut {fixed} r` may borrow something else later)"));
        }
        Some(Ty::value(intern_ref(base, mutable)))
    }

    /// How many `*` lead from a borrow to the value (`1` for `&i32`); `None` for no borrow.
    pub(super) fn ref_depth(t: Type) -> Option<usize> {
        let (mut t, mut n) = (t, 0);
        while let Some((elem, _)) = t.amp() {
            t = elem;
            n += 1;
        }
        (n > 0).then_some(n)
    }

    /// `r` of `r.x`: `*r`, also put in by `lower`.
    pub(super) fn open_ref(&mut self, e: &Spanned<Expr>, n: usize) -> Spanned<Expr> {
        self.coercions.insert((e.1.start, e.1.end), (n, false));
        let mut x = e.clone();
        for k in 1..=n {
            x = (Expr::Deref(Box::new(x)), e.1.start..e.1.end + k);
        }
        x
    }

    /// The place `e` with every borrow on the way opened (`r.pos.x`: `(*r).pos.x`);
    /// `None` when there is none.
    pub(super) fn open_expr(&mut self, e: &Spanned<Expr>) -> Option<Spanned<Expr>> {
        let (Expr::Field { base, .. } | Expr::Index { base, .. }) = &e.0 else { return None };
        let inner = self.open_expr(base);
        let at = inner.as_ref().unwrap_or(base);
        let n = self.expr_place(&at.0).and_then(|p| Self::ref_depth(p.ty.base));
        let new = match n {
            Some(n) => {
                let at = at.clone();
                Box::new(self.open_ref(&at, n))
            }
            None => Box::new(inner?),
        };
        Some(match &e.0 {
            Expr::Field { field, .. } => (Expr::Field { base: new, field: field.clone() }, e.1.clone()),
            Expr::Index { index, .. } => (Expr::Index { base: new, index: index.clone() }, e.1.clone()),
            _ => unreachable!(),
        })
    }

    pub(super) fn open_place(&mut self, p: &Place) -> Option<Spanned<Expr>> {
        if p.path.is_empty() {
            return None;
        }
        self.open_expr(&p.to_expr())
    }

    /// The variable a borrow is taken from (`s` for `s.r`, `*s.rr`, `l[0]`).
    pub(super) fn ref_root(&self, e: &Expr) -> Option<usize> {
        match e {
            Expr::Var(n) => self.lookup(n),
            Expr::Field { base, .. } | Expr::Index { base, .. } => self.ref_root(&base.0),
            Expr::Deref(p) => self.ref_root(&p.0),
            _ => None,
        }
    }

    /// Whether the `&mut T` in the place `e` may be used for changing: not when it
    /// is reached through something lent only for reading (Rust's `& &mut T`).
    fn ref_writable(&self, e: &Expr) -> bool {
        match e {
            Expr::Var(n) => self.lookup(n).is_none_or(|id| {
                let v = &self.vars[id];
                v.ty.reference != RefKind::Shared && !matches!(v.global, Some(GlobalKind::Const | GlobalKind::Static))
            }),
            Expr::Field { base, .. } | Expr::Index { base, .. } => self.read_borrow_part(e).is_none() && self.ref_writable(&base.0),
            Expr::Deref(p) => match self.inner_mut_place(&p.0, &mut false) {
                Some(t) if t.amp().is_some() => t.amp().is_some_and(|x| x.1) && self.ref_writable(&p.0),
                Some(t) if t.ptr().is_some() => t.ptr().is_some_and(|x| x.1),
                _ => self.ref_writable(&p.0),
            },
            _ => true,
        }
    }

    /// Whether `e` is a place behind a borrow `&T` (`*r`, `(*r).x`, `*l.getMut(0).unwrap()`),
    /// not behind a raw pointer.
    pub(super) fn behind_ref(&mut self, e: &Expr) -> bool {
        match e {
            Expr::Deref(p) => {
                let t = match self.inner_mut_place(&p.0, &mut false) {
                    Some(t) => t,
                    None => {
                        let quiet = std::mem::replace(&mut self.peek_quiet, true);
                        let mut_arg = std::mem::take(&mut self.mut_arg);
                        let t = self.peek_type_in(p, Ctx::Read);
                        self.mut_arg = mut_arg;
                        self.peek_quiet = quiet;
                        t.base
                    }
                };
                t.amp().is_some() || (t.ptr().is_none() && self.behind_ref(&p.0))
            }
            Expr::Field { base, .. } | Expr::Index { base, .. } => self.behind_ref(&base.0),
            _ => false,
        }
    }

    /// `*r` where `r` is a `&T` / `&mut T`: no `unsafe`, the borrow is known to be valid.
    pub(super) fn check_ref_deref(&mut self, p: &Spanned<Expr>, star: &Span, elem: Type, mutable: bool, write: bool) {
        self.amp_uses.insert((p.1.start, p.1.end));
        if !write {
            return;
        }
        let name = expr_text(&p.0).unwrap_or_else(|| "r".to_string());
        if !mutable {
            let t = intern_ref(elem, true);
            let root = self.ref_root(&p.0).map(|id| (self.vars[id].param.is_some(), self.vars[id].decl.clone()));
            let e = self.err(star, format!("cannot write through `{name}`: it is a borrow only for reading (`{}`)", intern_ref(elem, false)));
            if let Some((_, decl)) = &root {
                e.note(decl.clone(), "declared here");
            }
            let field = match &p.0 {
                Expr::Field { field, .. } => Some(field.0.clone()),
                _ => None,
            };
            e.help(if let Some(f) = field {
                format!("the field keeps a borrow; declare it as `{t} {f};` to change the value it borrows")
            } else if root.is_some_and(|r| r.0) {
                format!("declare the parameter as `{t} {name}`; the caller then writes `&mut x`")
            } else {
                format!("borrow the value for changing: `{t} {name} = &mut x;` (the variable `x` must be `mut`)")
            });
            return;
        }
        if !self.ref_writable(&p.0) {
            self.err(star, format!("cannot write through `{name}`: it is reached through something lent only for reading"))
                .label(format!("`{}` can change its value only when nothing else can use it", intern_ref(elem, true)))
                .help("lend the value that holds the borrow for changing (`mut`)");
            return;
        }
        if let Some(root) = self.ref_root(&p.0) {
            let part = self.part_behind(p, star);
            self.access_part(root, &part, Access::Write, star);
        }
    }

    /// The type expected from the expression at `span`, noted by `check_expr_inner`.
    pub(super) fn wanted_ref(&mut self, span: &Span) -> Option<Type> {
        self.ref_want.filter(|(at, _)| *at == (span.start, span.end)).map(|(_, t)| t)
    }

    /// The borrow in the place `e` (a `&T` / `&mut T`) used as a value. `&T` is
    /// copied. `&mut T` is lent on (Rust's reborrow): `e` can be used again when
    /// the new borrow is not needed any more.
    pub(super) fn take_ref(&mut self, e: &Spanned<Expr>, t: Type, want: Option<Type>) -> (Ty, Vec<Origin>) {
        let key = (e.1.start, e.1.end);
        self.lent_carried.remove(&key);
        let Some((elem, mutable)) = t.amp() else { return plain(t) };
        let root = self.ref_root(&e.0);
        if !mutable {
            if let Some(root) = root {
                let part = self.part_of(e);
                self.access_part(root, &part, Access::Read, &e.1);
            }
            return plain(t);
        }
        let only_read = want.and_then(|w| w.amp().or(w.ptr())).is_some_and(|(_, w)| !w);
        if !only_read && !self.ref_writable(&e.0) {
            let text = expr_text(&e.0).unwrap_or_else(|| "it".to_string());
            self.err(&e.1, format!("cannot lend `{text}` for changing: it is reached through something lent only for reading"))
                .help(format!("take a borrow for reading: `&*{text}`"));
            return plain(t);
        }
        if let Some(root) = root {
            let part = self.part_of(e);
            self.access_part(root, &part, if only_read { Access::Read } else { Access::BorrowMut }, &e.1);
            let reborrow = self.free_at_end(root);
            self.lent_carried.insert(key, vec![Origin::Local { target: root, part, mutable: !only_read, span: e.1.clone(), reborrow, lt: None }]);
        }
        plain(if only_read { intern_ref(elem, false) } else { t })
    }

    /// A borrow of the value of type `t` in the place `e` behind a borrow (`&mut (*r).x`,
    /// `f(mut *r)`, a method of `*r`). The place was checked before.
    pub(super) fn ref_borrow(&mut self, e: &Spanned<Expr>, t: Ty, mutable: bool, span: &Span) -> (Ty, Vec<Origin>) {
        self.borrows.insert((e.1.start, e.1.end), ());
        let origins = match self.ref_root(&e.0) {
            Some(root) => {
                let part = self.part_of(e);
                self.access_part(root, &part, if mutable { Access::BorrowMut } else { Access::Read }, span);
                let v = &self.vars[root];
                let mut o = if v.param.is_some() && v.ty.is_ref() && !mutable {
                    // What the parameter holds lives longer than the parameter.
                    self.out_of_part(root, &part, self.contents(v.param_bits & !CONTENTS_MASK, None))
                } else {
                    self.out_of_part(root, &part, Self::with_mutability(self.origins_of(root), mutable))
                };
                let copied = deref_root(&e.0).and_then(|p| self.inner_mut_place(&p.0, &mut false)).is_some_and(|t| matches!(t.amp(), Some((_, false))));
                if !copied {
                    o.push(Origin::Local { target: root, part, mutable, span: span.clone(), reborrow: self.free_at_end(root), lt: None });
                }
                o
            }
            None => deref_root(&e.0).map(|p| self.carried(p)).unwrap_or_default(),
        };
        (Ty { base: t.base, reference: if mutable { RefKind::Mut } else { RefKind::Shared } }, origins)
    }

    /// Whether what the variable `root` borrows for changing can stay lent on after the
    /// variable ends: not when its clean-up (`Drop`) may still use it.
    pub(super) fn free_at_end(&self, root: usize) -> bool {
        self.vars[root].ty.is_ref() || !self.drop_reads(self.vars[root].ty.base)
    }

    /// A borrow of a place behind a field that keeps a borrow (`r.p`, `r.p.score` with
    /// `&'a Player p;`) of a variable that is no borrow itself. Like in Rust it points to
    /// what the variable borrows, not into the variable. When every borrow on the way is
    /// for changing, the field also waits until the new borrow ends.
    pub(super) fn field_borrow(&self, info: &PlaceInfo, mutable: bool, span: &Span) -> Vec<Origin> {
        let mut o = self.out_of_part(info.root, &info.part, self.origins_of(info.root));
        if !info.via_read {
            o.push(Origin::Local { target: info.root, part: info.part.clone(), mutable, span: span.clone(), reborrow: self.free_at_end(info.root), lt: None });
        }
        o
    }

    /// A borrow of the place `info`: a variable or a part of it.
    pub(super) fn root_origins(&mut self, info: &PlaceInfo, mutable: bool, span: &Span) -> Vec<Origin> {
        let (root, part) = (info.root, info.part.clone());
        self.access_part(root, &part, if mutable { Access::BorrowMut } else { Access::Borrow }, span);
        if info.via_borrow && !self.vars[root].ty.is_ref() {
            return self.field_borrow(info, mutable, span);
        }
        if !self.vars[root].ty.is_ref() {
            return vec![Origin::Local { target: root, part, mutable, span: span.clone(), reborrow: false, lt: None }];
        }
        let mut o = Self::with_mutability(self.origins_of(root), mutable);
        if self.vars[root].ty.reference == RefKind::Mut {
            o.push(Origin::Local { target: root, part, mutable, span: span.clone(), reborrow: true, lt: None });
        }
        o
    }

    /// Whether a `&T` / `&mut T` at `e` fits a `&U[]` as a slice of all the values
    /// in `T` (an array, a `List`): `sum(&a)` is `sum(&a[0..$])`, put in by `lower`.
    pub(super) fn ref_to_slice(&mut self, e: &Spanned<Expr>, found: Type, expected: Type) -> bool {
        let (Some((from, fw)), Some((to @ Type::Slice(_), tw))) = (found.amp(), expected.amp()) else { return false };
        if matches!(from, Type::Slice(_)) || (tw && !fw) || self.view_elem(from) != to.elem() {
            return false;
        }
        self.op_uses.insert((e.1.start, e.1.end), OpUse::AsSlice(tw));
        true
    }

    /// A new borrow made by `&x` at `span`.
    pub(super) fn new_ref(&mut self, t: Type, mutable: bool, span: &Span, origins: Vec<Origin>) -> (Ty, Vec<Origin>) {
        self.lent_carried.insert((span.start, span.end), origins);
        if let Type::Slice(_) = t {
            self.slice_refs.insert((span.start, span.end));
        }
        plain(intern_ref(t, mutable))
    }

    /// Whether `&e` borrows a value that is not stored anywhere (`&5`, `&count()`),
    /// or a `const`, which is a new value at every use (what the `const` borrows is stored).
    pub(super) fn no_place(&self, e: &Spanned<Expr>) -> bool {
        match expr_to_place(e) {
            None => !is_deref_place(&e.0),
            Some(p) => self.lookup(&p.root.0).is_some_and(|id| self.vars[id].global == Some(GlobalKind::Const) && !self.behind_const(id, &p)),
        }
    }

    /// `&5`, `&MAX`, `&[1, 2]`: a constant value lent only for reading lives as long
    /// as the program (Rust's constant promotion). Any other
    /// value lives for the statement.
    fn promotes(&mut self, e: &Spanned<Expr>, t: Type) -> bool {
        !crate::types::needs_own_place(t) && self.is_constant(e) && crate::types::type_expr(t, &e.1).is_some()
    }

    /// Whether the value of `e` is known while compiling and nothing runs to get it.
    fn is_constant(&mut self, e: &Spanned<Expr>) -> bool {
        match &e.0 {
            Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Char(_) | Expr::Str(_) | Expr::Bytes(_) => true,
            Expr::Unary(UnOp::Neg, x) => matches!(x.0, Expr::Int(_) | Expr::Float(_)) || (self.const_int_expr(&e.0).is_some() && self.const_names(e, &mut Vec::new())),
            Expr::Binary(..) => self.const_int_expr(&e.0).is_some() && self.const_names(e, &mut Vec::new()),
            Expr::Var(n) => self.lookup(n).is_some_and(|id| self.vars[id].global == Some(GlobalKind::Const)) && self.const_names(e, &mut Vec::new()),
            Expr::Field { base, .. } => matches!(base.0, Expr::Var(_) | Expr::Field { .. }) && self.is_constant(base),
            Expr::Index { base, index } => {
                self.const_int_expr(&index.0).is_some()
                    && self.const_names(index, &mut Vec::new())
                    && matches!(base.0, Expr::Var(_) | Expr::Field { .. } | Expr::Index { .. })
                    && self.is_constant(base)
                    && matches!(self.peek_type_in(base, Ctx::Read).base, Type::Array(_))
            }
            Expr::Variant { args, .. } => match args {
                VariantArgs::None => true,
                VariantArgs::Tuple(items, _) => items.iter().all(|x| self.is_constant(x)),
                VariantArgs::Named(fields) => fields.iter().all(|(_, x)| self.is_constant(x)),
            },
            Expr::Array(items) | Expr::Tuple(items) => items.iter().all(|x| self.is_constant(x)),
            Expr::ArrayRepeat { value, counts } => self.is_constant(value) && counts.iter().all(|c| matches!(c.0, Expr::Int(_))),
            Expr::StructLit { fields, .. } => fields.iter().all(|(_, x)| self.is_constant(x)),
            _ => false,
        }
    }

    /// Whether `value` of a `const` inside a function may be stored in a hidden global;
    /// the answer is the `const`s of the function it uses.
    pub(super) fn keepable_const(&mut self, value: &Spanned<Expr>, t: Type) -> Option<Vec<usize>> {
        if crate::types::needs_own_place(t) || crate::types::type_expr(t, &value.1).is_none() {
            return None;
        }
        let mut used = Vec::new();
        self.const_names(value, &mut used).then_some(used)
    }

    /// Whether the new array `value` of a `const` or a `static` slice can be stored in
    /// a hidden global; the `const`s of the function it uses are kept too.
    pub(super) fn keep_for_ever(&mut self, value: &Spanned<Expr>, t: Type, local: bool) -> bool {
        if crate::types::needs_own_place(t) || crate::types::type_expr(t, &value.1).is_none() {
            return false;
        }
        if local && !self.const_names(value, &mut Vec::new()) {
            return false;
        }
        self.keep_consts(value);
        true
    }

    /// Collects the `const`s of the function used in `e`; `false` when `e` cannot
    /// stand outside of the function.
    fn const_names(&self, e: &Spanned<Expr>, used: &mut Vec<usize>) -> bool {
        match &e.0 {
            Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Char(_) | Expr::Str(_) | Expr::Bytes(_) => true,
            Expr::Var(n) => match self.lookup(n) {
                Some(id) if self.scopes[0].get(n) != Some(&id) => {
                    used.push(id);
                    self.local_consts.contains_key(&id)
                }
                _ => true,
            },
            Expr::Unary(_, x) | Expr::Own(x) | Expr::Cast { inner: x, .. } | Expr::Field { base: x, .. } => self.const_names(x, used),
            Expr::Binary(l, _, r) | Expr::Index { base: l, index: r } => self.const_names(l, used) && self.const_names(r, used),
            Expr::Ternary(a, b, c) => self.const_names(a, used) && self.const_names(b, used) && self.const_names(c, used),
            Expr::Array(items) | Expr::Tuple(items) => items.iter().all(|x| self.const_names(x, used)),
            Expr::ArrayRepeat { value, counts } => self.const_names(value, used) && counts.iter().all(|c| self.const_names(c, used)),
            Expr::StructLit { targs, fields, .. } => targs.is_empty() && fields.iter().all(|(_, x)| self.const_names(x, used)),
            Expr::Variant { args, .. } => match args {
                VariantArgs::None => true,
                VariantArgs::Tuple(items, _) => items.iter().all(|x| self.const_names(x, used)),
                VariantArgs::Named(fields) => fields.iter().all(|(_, x)| self.const_names(x, used)),
            },
            Expr::Path { ty, .. } => self.struct_ids.contains_key(&ty.0) || self.enum_ids.contains_key(&ty.0),
            Expr::Call(f, args) => (matches!(f.0, Expr::Var(_)) || (matches!(f.0, Expr::Path { .. }) && self.const_names(f, used))) && args.iter().all(|x| self.const_names(x, used)),
            _ => false,
        }
    }

    /// The `const`s of the function used in the kept value `e` get hidden globals too.
    fn keep_consts(&mut self, e: &Spanned<Expr>) {
        let mut used = Vec::new();
        self.const_names(e, &mut used);
        while let Some(id) = used.pop() {
            if let Some((name, t, more)) = self.local_consts.get(&id) {
                if self.kept_consts.insert(*name, *t).is_none() {
                    used.extend(more);
                }
            }
        }
    }

    /// `r := &count();`: the new value must live as long as `r`. Not when the
    /// call gives a borrow (`&l.first()`), which has its own source. The answer is
    /// whether the value is given away to the hidden variable (`own`).
    pub(super) fn keeps_temp(&mut self, ty: Option<&Spanned<TypeExpr>>, value: &Spanned<Expr>) -> Option<bool> {
        let Expr::AddrOf { mutable, raw: false, inner } = &value.0 else { return None };
        if ty.is_some_and(|t| !matches!(t.0, TypeExpr::Ptr { amp: true, .. })) || !self.no_place(inner) {
            return None;
        }
        if matches!(inner.0, Expr::Slice { .. } | Expr::Own(_)) {
            return None;
        }
        let quiet = std::mem::replace(&mut self.peek_quiet, true);
        let t = self.peek_type_in(inner, Ctx::Read);
        let call = matches!(inner.0, Expr::Call(..) | Expr::MethodCall { .. });
        let new = if t.is_copy() || !call {
            !call || !self.peek_type_in(inner, Ctx::Bind).is_ref()
        } else {
            !self.peek_type_in(&(Expr::Own(inner.clone()), inner.1.clone()), Ctx::Bind).is_unknown()
        };
        self.peek_quiet = quiet;
        let new = new && (*mutable || !self.promotes(inner, t.base));
        if !new || t.is_unknown() || t.base == Type::Void {
            return None;
        }
        let place = expr_to_place(inner);
        if let Some(p) = place.as_ref().filter(|_| *mutable) {
            self.const_copy(p, inner, &value.1);
        }
        // (every use of a `const` is a new value already)
        Some(!t.is_copy() && place.is_none())
    }

    /// `&mut MAX`: every use of a `const` is a new value, so a copy is lent.
    fn const_copy(&mut self, place: &Place, inner: &Spanned<Expr>, span: &Span) {
        let text = place_string(place);
        self.const_copies.insert((inner.1.start, inner.1.end));
        if self.warnings.iter().any(|w| w.span == *span) {
            return;
        }
        let mut d = Diag::new(span.clone(), format!("`&mut {text}` changes only a temporary copy: `{}` is a `const`", place.root.0));
        d.label(format!("`{}` keeps its value", place.root.0));
        d.help(format!("copy it into a variable first (`mut x := {text};`), or declare it as `static mut` if the whole program should see the change"));
        self.warnings.push(d);
    }

    /// `f(&5)`, `f(&count())`: a borrow of a new value, which lives to the end of
    /// the statement. `&l.first()` borrows what the call lends.
    pub(super) fn amp_temp(&mut self, mutable: bool, inner: &Spanned<Expr>, span: &Span, expected: Option<Type>) -> (Ty, Vec<Origin>) {
        let text = expr_text(&inner.0).unwrap_or_else(|| "...".to_string());
        if let Expr::Own(_) = &inner.0 {
            self.err(&inner.1, "`own` is not needed here: `&` only borrows the new value").help("remove `own`");
            return unknown();
        }
        let (t, mut origins) = if matches!(inner.0, Expr::Call(..) | Expr::MethodCall { .. } | Expr::Slice { .. }) {
            let elem = expected.and_then(|t| t.amp()).and_then(|(t, _)| t.elem());
            self.temp_slice = matches!(inner.0, Expr::Slice { .. }).then_some(elem);
            let r = self.temp_receiver(inner, mutable);
            self.temp_slice = None;
            if self.global_value && !mutable && !r.0.is_ref() && !r.0.is_unknown() && !matches!(inner.0, Expr::Slice { .. }) && self.keep_for_ever(inner, r.0.base, true) {
                // `const &i32 A = &two();`
                self.op_uses.insert((inner.1.start, inner.1.end), OpUse::Promote(r.0.base));
                return self.new_ref(r.0.base, false, span, Vec::new());
            }
            r
        } else {
            let want = expected.and_then(|t| t.amp()).map(|(e, _)| Ty::value(e));
            let t = self.check_expr(inner, want, Ctx::Read);
            self.take_origins();
            // (the borrow in the value of a `const` or a `static` lives as long as it)
            let fixed = !mutable && (self.promotes(inner, t.base) || (self.global_value && self.keep_for_ever(inner, t.base, true)));
            if let Some(place) = expr_to_place(inner).filter(|_| mutable) {
                self.const_copy(&place, inner, span);
            }
            let origins = if fixed { Vec::new() } else { vec![Origin::Temp(inner.1.clone())] };
            if fixed {
                self.keep_consts(inner);
                self.op_uses.insert((inner.1.start, inner.1.end), OpUse::Promote(t.base));
            }
            (Ty::value(t.base), origins)
        };
        if t.is_unknown() {
            return unknown();
        }
        if t.base == Type::Void {
            self.err(&inner.1, "a `void` function call has no value to borrow");
            return unknown();
        }
        if mutable && t.reference == RefKind::Shared {
            self.err(span, format!("cannot lend `{text}` for changing: it gives a borrow only for reading"))
                .help(format!("write `&{text}`"));
            return unknown();
        }
        if carries_borrow(t.base) {
            origins.extend(self.carried(inner));
        }
        self.new_ref(t.base, mutable, span, Self::with_mutability(origins, mutable))
    }

    /// `&x`, `&mut p.x`, `&a[i]`: a borrow of a variable or its part.
    pub(super) fn amp_place(&mut self, place: &Place, mutable: bool, inner: &Spanned<Expr>, span: &Span) -> (Ty, Vec<Origin>) {
        let (t, mut origins) = if mutable {
            let old = std::mem::replace(&mut self.mut_arg, true);
            let r = self.mut_ref(place, &inner.1, Ctx::Bind);
            self.mut_arg = old;
            r
        } else {
            let Some(info) = self.resolve_place(place) else { return unknown() };
            if info.ty.is_unknown() {
                return unknown();
            }
            let old = self.borrow_copy_at.replace((inner.1.start, inner.1.end));
            let r = self.bind_place(&info, &inner.1);
            self.borrow_copy_at = old;
            r
        };
        if t.is_unknown() {
            return unknown();
        }
        if carries_borrow(t.base) {
            origins.extend(self.carried(inner));
        }
        self.new_ref(t.base, mutable, span, origins)
    }

    /// `mut *r`, `mut (*r).x`: the value behind a borrow, lent for changing.
    pub(super) fn mut_behind_ref(&mut self, inner: &Spanned<Expr>, span: &Span, ctx: Ctx) -> (Ty, Vec<Origin>) {
        let t = self.deref_place_type(inner, ctx == Ctx::Bind);
        if t.is_unknown() {
            return unknown();
        }
        let text = match &inner.0 {
            Expr::Deref(p) => expr_text(&p.0).map(|p| format!("*{p}")),
            e => expr_text(e),
        };
        let text = text.unwrap_or_else(|| "*r".to_string());
        if ctx != Ctx::Bind {
            self.err(span, "`mut` lends a value for changing, but here it is only read or copied").help(format!("write just `{text}`"));
            return (Ty::value(t.base), Vec::new());
        }
        if is_simple(t) && !self.mut_arg {
            self.err(span, format!("`{text}` is `{t}`, which is copied; `mut` lends it only to a parameter `mut {t} x`"))
                .help(format!("write `{text}` to get a copy, or `&mut {text}` to keep a borrow"));
            return (Ty { base: t.base, reference: RefKind::Mut }, Vec::new());
        }
        self.ref_borrow(inner, t, true, span)
    }

    /// How many borrows `mut e` goes through to the value it lends: `heal(mut q)`
    /// with `&mut Player q` lends `*q`, like `heal(mut b)` with a `Box`. Not where
    /// the borrow itself is lent (a parameter `mut &mut T x`).
    pub(super) fn lends_through(&self, e: &Spanned<Expr>, expected: Option<Ty>) -> Option<usize> {
        let mut t = match self.inner_mut_place(&e.0, &mut false) {
            Some(t) => t,
            None => self.expr_place(&e.0)?.ty.base,
        };
        let want = expected.map(|t| t.base);
        let mut n = 0;
        while let Some((elem, _)) = t.amp().filter(|_| want != Some(t)) {
            t = elem;
            n += 1;
        }
        (n > 0).then_some(n)
    }

    /// `mut q` where `q` is a borrow: `mut *q`, also put in by `lower`.
    pub(super) fn mut_through(&mut self, e: &Spanned<Expr>, span: &Span, expected: Option<Ty>, ctx: Ctx) -> Option<(Ty, Vec<Origin>)> {
        let n = self.lends_through(e, expected).filter(|_| ctx == Ctx::Bind)?;
        self.coercions.insert((span.start, span.end), (n, true));
        let mut x = e.clone();
        for k in 1..=n {
            x = (Expr::Deref(Box::new(x)), span.start..span.end + k);
        }
        Some(self.mut_behind_ref(&x, span, ctx))
    }

    /// `match (r)`, `foreach (x in r)` with a borrow `r`: `*r` (`mut *r` for
    /// `mut r`), also put in by `lower`.
    pub(super) fn value_behind(&mut self, e: &Spanned<Expr>) -> Option<Spanned<Expr>> {
        let inner = match &e.0 {
            Expr::MutRef(p) => (p.to_expr().0, e.1.clone()),
            Expr::MutOf(i) => (**i).clone(),
            Expr::Own(_) => return None,
            _ => e.clone(),
        };
        let quiet = std::mem::replace(&mut self.peek_quiet, true);
        let t = self.peek_type_in(&inner, Ctx::Read).base;
        self.peek_quiet = quiet;
        let n = Self::ref_depth(t)?;
        if !is_mut_arg(&e.0) {
            return Some(self.open_ref(e, n));
        }
        self.coercions.insert((e.1.start, e.1.end), (n, true));
        let mut x = inner;
        for k in 1..=n {
            x = (Expr::Deref(Box::new(x)), e.1.start..e.1.end + k);
        }
        Some((Expr::MutOf(Box::new(x)), e.1.start..e.1.end + n + 1))
    }

    /// `mut l.getMut(0).unwrap()`: the call at `e` gives a `&mut T`, so the value
    /// behind it is lent, also put in by `lower`.
    pub(super) fn lent_by_call(&mut self, e: &Spanned<Expr>, t: Ty, o: Vec<Origin>, span: &Span) -> (Ty, Vec<Origin>) {
        let Some((elem, true)) = t.base.amp().filter(|_| t.reference != RefKind::Mut) else { return (t, o) };
        self.amp_uses.insert((e.1.start, e.1.end));
        self.coercions.insert((span.start, span.end), (1, true));
        let origins = self.carried(e);
        (Ty { base: elem, reference: RefKind::Mut }, origins)
    }

    /// `*r = s;` where `s` borrows something: the variable behind `r` keeps it. An
    /// error when that variable is not one of this function.
    pub(super) fn store_through_ref(&mut self, target: &Spanned<Expr>, origins: Vec<Origin>, value: &Spanned<Expr>) {
        let mut known: Vec<usize> = Vec::new();
        let mut own_bits = 0;
        let from = match self.ref_root(&target.0) {
            Some(root) => {
                known.push(root);
                self.origins_of(root)
            }
            // `v.getMut(0).unwrap().push(s)`: what the call borrows.
            None => deref_root(&target.0).map(|p| self.carried(p)).unwrap_or_default(),
        };
        for o in from {
            match o {
                Origin::Local { target, .. } => known.push(target),
                Origin::Param(b, _) => own_bits |= b | self.contents_bits(b),
                Origin::Temp(_) => {}
            }
        }
        // What the value already holds may be stored back into it.
        let new = origins.iter().any(|o| match o {
            Origin::Local { target, .. } => !known.contains(target),
            Origin::Param(b, _) => b & !own_bits != 0 || !self.stays_in_place(o),
            Origin::Temp(_) => true,
        });
        if !new {
            return;
        }
        if own_bits == 0 && !known.is_empty() {
            // Only variables of this function can be behind `r`: any of them may keep it now.
            let origins = self.unmarked(origins);
            self.store_in(&known, origins, value);
            return;
        }
        let text = match &target.0 {
            Expr::Deref(p) => expr_text(&p.0).map(|p| format!("*{p}")),
            e => expr_text(e),
        };
        let mut text = text.unwrap_or_else(|| "*r".to_string());
        if text.contains('.') {
            // (`this.out.push(...)` is written without the `*`)
            text = text.trim_start_matches('*').to_string();
        }
        self.err(&value.1, format!("cannot store something borrowed in `{text}`: it changes a variable elsewhere, which may live longer"))
            .label("borrowed")
            .help("store it in the variable itself, or store a value that borrows nothing (a literal, a `const`)");
    }

    /// `*next() += 1;` written with a call: the call must run only once.
    pub(super) fn compound_once(&mut self, target: &Spanned<Expr>, value: &Spanned<Expr>) -> Option<Stmt> {
        let Expr::Binary(l, ..) = &value.0 else { return None };
        if l.1 != target.1 {
            return None;
        }
        let p = deref_root(&target.0)?;
        if !has_call(&p.0) {
            return None;
        }
        let quiet = std::mem::replace(&mut self.peek_quiet, true);
        let marker = self.marker_optional.replace((p.1.start, p.1.end));
        let t = self.peek_type_in(p, Ctx::Bind);
        self.marker_optional = marker;
        self.peek_quiet = quiet;
        let held = if t.base.amp().is_some() || t.base.ptr().is_some() {
            op_traits::Held::Pointer
        } else if !crate::types::has_impl(t.base, "std::core::DerefMut") {
            return None;
        } else if t.is_ref() {
            op_traits::Held::Place
        } else {
            op_traits::Held::Value(t.is_copy())
        };
        self.op_uses.insert((target.1.start, target.1.end), OpUse::Once(held));
        Some(op_traits::assign_once(target, value, held))
    }
}

fn has_call(e: &Expr) -> bool {
    match e {
        Expr::Call(..) | Expr::MethodCall { .. } => true,
        Expr::Field { base, .. } | Expr::Index { base, .. } => has_call(&base.0),
        Expr::Deref(x) | Expr::Own(x) | Expr::MutOf(x) => has_call(&x.0),
        Expr::Variant { args: VariantArgs::Tuple(..), .. } => true,
        _ => false,
    }
}

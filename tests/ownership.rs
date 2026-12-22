//! Temporaries, chained `mut this` calls, `own` before literals and fields
//! given away (partial moves) – in the interpreter and in native programs.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Runs `flint <args> file` on `src`; gives (success, stdout, stderr without colors).
fn flint(args: &[&str], src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir: PathBuf = std::env::temp_dir().join(format!("flint_own_{}_{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("main.fl");
    std::fs::write(&path, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).args(args).arg(&path).current_dir(&dir).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let strip = |b: &[u8]| {
        let s = String::from_utf8_lossy(b).replace("\r\n", "\n");
        let mut out = String::new();
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\u{1b}' {
                for c in chars.by_ref() {
                    if c == 'm' {
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    };
    (out.status.success(), strip(&out.stdout), strip(&out.stderr))
}

fn have_clang() -> bool {
    Command::new("clang").arg("--version").output().is_ok_and(|o| o.status.success())
}

/// Runs the program in the interpreter and (with clang) as a native program;
/// both must print `expected`.
fn runs(src: &str, expected: &str) {
    let (ok, out, err) = flint(&["run", "--interp", "--heap-stats"], src);
    assert!(ok, "interpreter failed:\n{err}");
    assert_eq!(out.trim(), expected.trim(), "interpreter output");
    assert!(!err.contains("leak"), "{err}");
    if have_clang() {
        let (ok, out, err) = flint(&["run"], src);
        assert!(ok, "native program failed:\n{err}");
        assert_eq!(out.trim(), expected.trim(), "native output");
    }
}

fn check_err(src: &str, expected: &[&str]) {
    let (ok, _, err) = flint(&["check"], src);
    assert!(!ok, "program was accepted, expected errors: {expected:?}");
    for e in expected {
        assert!(err.contains(e), "expected `{e}` in:\n{err}");
    }
}

const BUILDER: &str = "
struct Builder { i32 total; }
impl Builder {
    mut Builder fn add(mut this, i32 n) { this.total += n; return this; }
    Builder fn view(this) { return this; }
    void fn show(this) { println(\"{0}\", this.total); }
}
";

// ----- temporaries and chained calls ----------------------------------------

#[test]
fn chained_mut_calls_change_the_variable() {
    runs(
        &format!("{BUILDER}
void fn main() {{
    mut b := own Builder {{ total = 0 }};
    b.add(1).add(2).add(3);
    b.show();
    x := mut b.add(10).add(20);
    x.add(5);
    b.show();
}}"),
        "6\n41",
    );
}

#[test]
fn mut_methods_on_temporaries() {
    runs(
        "
struct Noisy { i32 id; }
impl Drop for Noisy { void fn drop(mut this) { println(\"{0}\", \"drop \" + this.id.toString()); } }
impl Noisy {
    mut Noisy fn bump(mut this) { this.id += 10; return this; }
    void fn show(this) { println(\"{0}\", this.id); }
}
own Noisy fn make(i32 id) { return Noisy { id = id }; }
void fn main() {
    (Noisy { id = 1 }).bump().bump().show();
    make(2).bump().show();
    println(\"end\");
}",
        "21\ndrop 21\n12\ndrop 12\nend",
    );
}

#[test]
fn chained_copy_struct_changes_the_original() {
    runs(
        "
copy struct P { i32 x; }
impl P { mut P fn inc(mut this) { this.x++; return this; } }
void fn main() {
    mut p := P { x = 0 };
    p.inc().inc().inc();
    println(\"{0}\", p.x);
}",
        "3",
    );
}

#[test]
fn chained_borrow_is_checked() {
    check_err(
        &format!("{BUILDER}
void fn main() {{
    mut b := own Builder {{ total = 0 }};
    x := mut b.add(1);
    b.show();
    x.add(3);
}}"),
        &["cannot lend `b` because it is lent for changing"],
    );
    check_err(
        &format!("{BUILDER}
void fn main() {{
    c := own Builder {{ total = 0 }};
    c.add(1).add(2);
}}"),
        &["because `c` is not `mut`"],
    );
    check_err(
        &format!("{BUILDER}
void fn main() {{
    mut b := own Builder {{ total = 0 }};
    b.view().add(1);
}}"),
        &["`add` changes `this`, but this call only lends the value for reading"],
    );
}

#[test]
fn borrow_of_a_temporary_cannot_be_kept() {
    check_err(
        &format!("{BUILDER}
void fn main() {{
    x := mut (Builder {{ total = 0 }}).add(1);
    x.show();
}}"),
        &["this temporary value ends at the end of the statement, but a borrow of it is kept"],
    );
    check_err(
        "
struct Inner { i32 v; }
struct Outer { Inner inner; }
impl Outer { Inner fn get(this) { return this.inner; } }
own Outer fn make() { return Outer { inner = Inner { v = 1 } }; }
void fn main() {
    x := make().get();
    println(\"{0}\", x.v);
}",
        &["borrowed by `x`"],
    );
}

#[test]
fn own_this_on_a_borrowed_result_is_an_error() {
    check_err(
        "
struct Bag { String s; }
impl Bag { void fn consume(own this) { println(\"{0}\", this.s); } }
struct Two { Bag a; }
impl Two { Bag fn first(this) { return this.a; } }
void fn main() {
    t := own Two { a = Bag { s = own String::from(\"x\") } };
    t.first().consume();
}",
        &["`consume` takes `own this`, but this call only lends the value"],
    );
}

// ----- `own` before literals -------------------------------------------------

#[test]
fn own_marks_literals_that_get_an_owner() {
    runs(
        "
struct Player { String name; }
impl Player { void fn hi(this) { println(\"{0}\", this.name); } }
copy struct Pt { i32 x; }
struct Team { Player leader; }
enum Shape { Circle(f64), Named { String n } }
void fn take(own Player p) { p.hi(); }
void fn show(Player p) { p.hi(); }
own Player fn make() { return Player { name = own String::from(\"made\") }; }
void fn main() {
    p := own Player { name = own String::from(\"a\") };
    mut q := own Player { name = own String::from(\"b\") };
    q = own Player { name = own String::from(\"c\") };
    take(own Player { name = own String::from(\"d\") });
    show(Player { name = own String::from(\"e\") });
    mut t := own Team { leader = Player { name = own String::from(\"f\") } };
    t.leader = own Player { name = own String::from(\"g\") };
    arr := own [Player { name = own String::from(\"h\") }];
    tup := own (Player { name = own String::from(\"i\") }, 5);
    o := own Some(Player { name = own String::from(\"j\") });
    s := own Shape::Named { n = own String::from(\"k\") };
    Option<Player> none = None;
    pt := Pt { x = 1 };
    (Player { name = own String::from(\"tmp\") }).hi();
    p.hi(); q.hi(); t.leader.hi(); arr[0].hi(); tup.0.hi(); make().hi();
    println(\"{0}\", pt.x);
}",
        "d\ne\ntmp\na\nc\ng\nh\ni\nmade\n1",
    );
}

#[test]
fn missing_or_extra_own_on_literals() {
    let pre = "struct Player { String name; }\ncopy struct Pt { i32 x; }\nstruct Team { Player leader; }\nvoid fn take(own Player p) {}\nvoid fn show(Player p) {}\n";
    for (body, msg, help) in [
        ("p := Player { name = own String::from(\"a\") };", "so it must be marked `own`", "write `p := own Player { ... };`"),
        ("mut t := own Team { leader = Player { name = own String::from(\"a\") } }; t.leader = Player { name = own String::from(\"b\") };", "so it must be marked `own`", "write `t.leader = own Player { ... };`"),
        ("take(Player { name = own String::from(\"a\") });", "so it must be marked `own`", "write `own Player { ... }`"),
        ("a := [Player { name = own String::from(\"a\") }];", "this array literal makes a new `Player[1]`", "write `a := own [...];`"),
        ("o := Some(Player { name = own String::from(\"a\") });", "must be marked `own`", "write `o := own Some(...);`"),
        ("pt := own Pt { x = 1 };", "`Pt` is a copy type", "write just `Pt { ... }`"),
        ("t := own Team { leader = own Player { name = own String::from(\"a\") } };", "`own` is written only before a struct literal that gets an owner", "write just `Player { ... }`"),
        ("show(own Player { name = own String::from(\"a\") });", "does not take ownership", "write just `Player { ... }`"),
    ] {
        check_err(&format!("{pre}void fn main() {{ {body} }}"), &[msg, help]);
    }
    check_err(
        "struct Player { String name; }\nown Player fn make() { return own Player { name = own String::from(\"a\") }; }\nvoid fn main() {}",
        &["`own` is not written at `return`", "write `return Player { ... };`"],
    );
}

// ----- fields given away (partial moves) -------------------------------------

const HOLDER: &str = "
struct Bag { String s; }
impl Bag {
    void fn consume(own this) { println(\"{0}\", \"consumed \" + this.s); }
    void fn look(this) { println(\"{0}\", this.s); }
}
struct Holder { Bag a; Bag b; String name; }
void fn take(own String s) { println(\"{0}\", \"took \" + s); }
own Holder fn holder(string x) {
    return Holder { a = Bag { s = own String::from(x) }, b = Bag { s = own String::from(\"b\") }, name = own String::from(\"n\") };
}
";

#[test]
fn fields_can_be_given_away() {
    runs(
        &format!("{HOLDER}
void fn main() {{
    h := own holder(\"A\");
    h.a.consume();
    h.b.look();
    take(own h.name);
    h.b.look();
    mut g := own holder(\"G\");
    g.a.consume();
    g.a = own Bag {{ s = own String::from(\"G2\") }};
    g.a.consume();
    n := own g.name;
    println(\"{{0}}\", n);
    for (mut i := 0; i < 3; i++) {{
        k := own holder(\"K\");
        if (i == 1) {{ k.b.consume(); }}
    }}
}}"),
        "consumed A\nb\ntook n\nb\nconsumed G\nconsumed G2\nn\nconsumed b",
    );
}

#[test]
fn a_field_given_away_cannot_be_used() {
    check_err(
        &format!("{HOLDER}
void fn show(Holder h) {{}}
void fn main() {{
    h := own holder(\"A\");
    h.a.consume();
    h.a.look();
    show(h);
}}"),
        &["`h.a` was given away and cannot be used any more", "`h` was partly given away: `h.a`"],
    );
    check_err(
        &format!("{HOLDER}
void fn main() {{
    mut k := own holder(\"A\");
    if (true) {{ k.a.consume(); }}
    k.a.look();
}}"),
        &["`k.a` may have been given away"],
    );
    check_err(
        &format!("{HOLDER}
void fn pass(Holder h) {{ h.a.consume(); }}
void fn main() {{}}"),
        &["cannot give away `h.a`: `h` is only borrowed"],
    );
    check_err(
        "
struct Bag { String s; }
impl Bag { void fn consume(own this) {} }
struct D { Bag a; }
impl Drop for D { void fn drop(mut this) {} }
void fn main() {
    d := own D { a = Bag { s = own String::from(\"x\") } };
    d.a.consume();
}",
        &["`D` has the trait `Drop`, so it is cleaned up as a whole"],
    );
}

#[test]
fn return_gives_a_field_away() {
    runs(
        &format!("{HOLDER}
struct Cell<T> {{ T value; }}
impl<T> Cell<T> {{
    own Cell<T> fn new(own T value) {{ return Cell<T> {{ value = own value }}; }}
    own T fn intoInner(own this) {{ return this.value; }}
}}
struct Loud {{ String s; }}
impl Drop for Loud {{ void fn drop(mut this) {{ println(\"drop {{0}}\", this.s); }} }}
struct Pair {{ Loud a; Loud b; }}
own Loud fn loud(string s) {{ return Loud {{ s = own String::from(s) }}; }}
own Pair fn pair(string a, string b) {{ return Pair {{ a = own loud(a), b = own loud(b) }}; }}
impl Pair {{
    own Loud fn first(own this) {{ return this.a; }}
    own (Loud, Loud) fn swap(own this) {{ return (this.b, this.a); }}
    own Option<Loud> fn maybe(own this, bool yes) {{
        if (yes) {{ return Some(this.b); }}
        return None;
    }}
}}
own String fn deep(own Holder h) {{ return h.a.s; }}
void fn main() {{
    c := own Cell<i32>::new(5);
    println(\"{{0}}\", c.intoInner());
    s := own Cell<String>::new(own String::from(\"text\"));
    t := own s.intoInner();
    println(\"{{0}}\", t);
    println(\"{{0}}\", deep(own holder(\"A\")));
    {{ f := own pair(\"a\", \"b\").first(); println(\"got {{0}}\", f.s); }}
    {{ x := own pair(\"c\", \"d\").swap(); println(\"got {{0}} {{1}}\", x.0.s, x.1.s); }}
    {{ m := own pair(\"e\", \"f\").maybe(true); println(\"{{0}}\", m.isSome()); }}
    {{ n := own pair(\"g\", \"h\").maybe(false); println(\"{{0}}\", n.isSome()); }}
}}"),
        "5\ntext\nA\ndrop b\ngot a\ndrop a\ngot d c\ndrop d\ndrop c\ndrop e\ntrue\ndrop f\ndrop g\ndrop h\nfalse",
    );
}

#[test]
fn return_of_a_field_that_cannot_be_given_away() {
    let types = "
struct N { String s; }
struct P { N a; N b; }
struct Q { P[2] ps; }
struct D { N a; }
impl Drop for D { void fn drop(mut this) {} }
struct W { P p; }
impl Deref for W { type Target = P; P fn deref(this) { return this.p; } }
void fn main() {}
";
    for (f, msg) in [
        ("impl P { own N fn f(this) { return this.a; } }", "cannot give away `this.a`: `this` is only borrowed"),
        ("impl P { own N fn f(mut this) { return this.a; } }", "cannot give away `this.a`: `this` is only borrowed"),
        ("own N fn f(P p) { return p.a; }", "return a copy: `return p.a.copy();`"),
        ("own N fn f(own P p) { return own p.a; }", "`own` is not written at `return`"),
        ("own N fn f(own Q q) { return q.ps[0].a; }", "it is inside an array or behind a pointer"),
        ("own N fn f(own D d) { return d.a; }", "`D` has the trait `Drop`, so it is cleaned up as a whole"),
        ("own N fn f(own W w) { return w.a; }", "`W` only lends it through `Deref`"),
        ("void fn f(own W w) { v := own w.a; }", "cannot give away `w.a`: `W` only lends it through `Deref`"),
        ("impl N { void fn eat(own this) {} } void fn f(own W w) { w.a.eat(); }", "`W` only lends it through `Deref`"),
        ("own (N, N) fn f(own P p) { return (p.a, p.a); }", "`p.a` was given away and cannot be used any more"),
    ] {
        check_err(&format!("{types}{f}\n"), &[msg]);
    }
}

#[test]
fn a_tuple_taken_apart_is_cleaned_up_once() {
    runs(
        r#"
struct Loud { String s; }
impl Drop for Loud { void fn drop(mut this) { println("drop {0}", this.s); } }
own Loud fn loud(string s) { return Loud { s = own String::from(s) }; }
own (Loud, i32, Loud) fn two(string a, string b) { return (own loud(a), 7, own loud(b)); }
own (String, String) fn texts() { return (own String::from("x"), own String::from("y")); }
void fn main() {
    { a, n, b := own two("a", "b"); println("{0} {1} {2}", a.s, n, b.s); }
    { _, _, c := own two("u", "c"); println("kept {0}", c.s); }
    { t := own two("d", "e"); d, _, _ := own t; println("kept {0}", d.s); }
    for (mut i := 0; i < 2; i++) { x, _ := own texts(); println("{0}", x); }
    { mut p, _, q := own two("f", "g"); p = own loud("h"); println("{0} {1}", p.s, q.s); }
}"#,
        "a 7 b\ndrop b\ndrop a\ndrop u\nkept c\ndrop c\ndrop e\nkept d\ndrop d\nx\nx\ndrop f\nh g\ndrop g\ndrop h",
    );
}

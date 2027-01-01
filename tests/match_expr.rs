//! Tests of `match` with a value, arms with several patterns and arms without a block.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_match_test_{}_{n}.fl", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint"))
        .arg(cmd).args(if cmd == "run" { &["--interp"][..] } else { &[][..] })
        .arg(&path)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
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


fn run_ok(src: &str) -> String {
    let (ok, out, err) = flint("run", src);
    assert!(ok, "program failed:\n{err}");
    out
}

/// Checks that the program is rejected and every expected text appears in the errors.
fn check_err(src: &str, expected: &[&str]) {
    let (ok, _, err) = flint("check", src);
    assert!(!ok, "program was accepted, expected errors: {expected:?}");
    for e in expected {
        assert!(err.contains(e), "expected `{e}` in:\n{err}");
    }
}

/// The native program must print the same (and not fall back to the interpreter).
fn both(src: &str, expected: &str) {
    assert_eq!(run_ok(src), expected, "in the interpreter");
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("flint_match_native_{}_{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("main.fl");
    std::fs::write(&path, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("run").arg(&path).current_dir(&dir).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && !err.contains("interpreter"), "native program:\n{err}");
    assert_eq!(String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"), expected, "native");
}

#[test]
fn values_of_arms_and_several_patterns() {
    both(
        r#"
enum Day { Mon, Tue, Sat, Sun }
enum Shape { Circle(f64), Ball(f64), Rect { f64 w, f64 h }, Dot }
enum Msg { Text(String), Name(String), Num(i32), Quit }
struct P { String name; i32 age; }

string fn kind(Day d) {
    return match (d) { Sat | Sun => "weekend", _ => "work" };
}
f64 fn area(Shape s) {
  return match (s) {
    Circle(r) | Ball(r) => 3.0 * r * r,
    Rect { w, h } => w * h,
    Dot => 0.0,
  };
}
own String fn text(Msg m) {
    return match (m) {
        Text(s) | Name(s) => s.copy(),
        Num(n) => return n.toString(),
        Quit => String::from("quit"),
    };
}
P fn pick(P a, Day d) { return match (d) { Mon => a, _ => a }; }
void fn show(P p) { print("{0} ", p.name); }
u8 fn small(u8 x) { return x; }

void fn main() {
    d := Day::Sun;
    print("{0} ", kind(d));
    name := match (d) { Sat => "sobota", Sun => "nedele", _ => "vsedni den", };
    print("{0} ", name);
    print("{0} ", area(Shape::Ball(2.0)));
    print("{0} ", area(Shape::Rect { w = 2.0, h = 3.0 }));
    print("{0} ", text(Msg::Text(own String::from("hi"))));
    print("{0} ", text(Msg::Num(5)));
    print("{0} ", text(Msg::Quit));
    a := own P { name = own String::from("Eva"), age = 30 };
    b := own P { name = own String::from("Jan"), age = 40 };
    who := match (d) { Sun => b, _ => a };
    print("{0} ", who.name);
    show(match (d) { Sun => a, _ => b });
    show(pick(a, d));
    mut sum := 0;
    foreach (i in 0..10) {
        sum += match (i % 2 == 0 ? Day::Mon : Day::Sat) {
            Mon | Tue => i,
            _ => { if (i > 6) { break; } continue; },
        };
    }
    print("{0} ", sum);
    n := match (d) { Mon => 1, _ => small(7) };
    print("{0} ", n);
    o := match (d) { Mon => None, _ => Some(3) };
    print("{0} ", o);
    s := match (d) { Mon => own String::from("x"), _ => own a.name.copy() };
    print("{0} ", s);
}
"#,
        concat!(
            "weekend nedele 12 6 hi 5 quit Jan Eva Eva 12 7 Some(3) Eva ",
        ),
    );
}

#[test]
fn short_arms_results_and_panic() {
    both(
        r#"
i32 fn say(string s, i32 n) { print("{0}", s); return n; }
enum Day { Mon, Tue, Sat, Sun }
void fn main() {
    d := Day::Sun;
    match (d) {
        Mon | Tue => print("work"),
        Sat => { print("sat"); }
        Sun => print("sun"),
    }
    r := i32::parse("12");
    v := match (r) { Ok(n) => n + 1, Err(_) => -1 };
    print("{0}", v);
    w := match (i32::parse("x")) { Ok(n) => n, Err(e) => say("bad", 0) };
    print("{0}", w);
    x := match (d) { Mon => panic("no"), _ => 4 };
    print("{0}", x);
    print("{0}", match (d) { Mon => 1, _ => 2 } + 10);
}
"#,
        concat!(
            "sun13bad0412",
        ),
    );
}

/// Every new value ends exactly once, also when an arm leaves its block.
#[test]
fn values_are_given_away_and_cleaned_up() {
    both(
        r#"
enum Day { Mon, Tue, Sat, Sun }
struct P { String name; i32 age; }
own P fn mk(string n, i32 a) { return P { name = own String::from(n), age = a }; }
struct D { i32 id; }
impl Drop for D { void fn drop(mut this) { print("-{0} ", this.id); } }
own D fn d(i32 i) { return D { id = i }; }

void fn eat(own D x) { print("eat{0} ", x.id); }
enum M { One(D), Two(D), No }
own D fn five() { t := own d(5); print("t{0} ", t.id); return t; }
i32 fn seven() { t := own d(7); return t.id; }
own D fn take(own M m) {
    return match (m) { One(_) | Two(_) => d(50), No => d(9) };
}
own M fn mkm(i32 i) { if (i == 1) { return M::One(own d(1)); } return M::Two(own d(2)); }
void fn main() {
    print("[{0}] ", take(own mkm(1)).id); print("[{0}]\n", take(M::No).id);
    k := Day::Sat;
    {
        a := own d(1);
        b := own d(2);
        c := match (k) { Mon => own a, _ => own b };
        print("c{0} ", c.id);
    }
    print("\n");
    eat(match (k) { Sat | Sun => own d(3), _ => own d(4) });
    print("\n");
    x := match (k) { Sat => own five(), _ => own d(6) };
    print("x{0}\n", x.id);
    y := match (k) { Sat => seven(), _ => 0 };
    print("y{0}\n", y);
    print("{0}\n", match (k) { Sat => d(8).id, _ => 0 });
}
"#,
        concat!(
            "-1 [50] -50 [9]\n",
            "-9 c2 -2 -1 \n",
            "eat3 -3 \n",
            "t5 x5\n",
            "-7 y7\n",
            "-8 8\n",
            "-5 ",
        ),
    );
}

#[test]
fn arms_that_lend_a_variable() {
    both(
        r#"
enum Day { Mon, Tue, Sat, Sun }
struct P { String name; i32 age; }
own P fn mk(string n, i32 a) { return P { name = own String::from(n), age = a }; }
struct D { i32 id; }
impl Drop for D { void fn drop(mut this) { print("-{0} ", this.id); } }
own D fn d(i32 i) { return D { id = i }; }

void fn birthday(mut P p) { p.age += 1; }
i32 fn len(string s) { return (i32)s.len(); }
i32 fn total(i32[] xs) { mut s := 0; foreach (x in xs) { s += x; } return s; }
i32 fn say(string s, i32 n) { print("{0}", s); return n; }
struct Two { i32 a; string b; }
struct Bag { P a; P b; }
impl Bag {
    mut P fn get(mut this, Day k) { return match (k) { Mon => this.a, _ => this.b }; }
    P fn see(this, Day k) { return match (k) { Mon => this.a, _ => this.b }; }
}
void fn main() {
    k := Day::Sat;
    j := Day::Mon;
    mut a := own mk("Eva", 30);
    mut b := own mk("Jan", 40);
    {
        w := match (k) { Mon => mut a, _ => mut b };
        w.age += 5;
        birthday(mut w);
    }
    print("{0} {1}\n", a.age, b.age);
    r := match (k) { Mon => &mut a.age, _ => &mut b.age };
    *r += 100;
    print("{0}\n", b.age);
    n := match (k) { Mon => 1, _ => match (j) { Mon => 22, _ => 3 } };
    print("{0}\n", n);
    t := Two { a = match (k) { Mon => 1, _ => 2 }, b = match (j) { Mon => "m", _ => "o" } };
    print("{0} {1}\n", t.a, t.b);
    print("{0}\n", len(match (k) { Mon => a.name, _ => b.name }));
    print("{0}\n", len(match (k) { Mon => "x", _ => b.name }));
    u := [1, 2, 3];
    v := [4, 5];
    print("{0}\n", total(match (k) { Mon => u, _ => v }));
    mut g := own Bag { a = own a, b = own b };
    { q := mut g.get(k); q.age = 1; }
    print("{0} {1}\n", g.see(k).age, g.see(j).age);
    f := i32 fn(i32 q) => match (q > 3 ? Day::Mon : Day::Sun) { Mon => q * 2, _ => q };
    print("{0} {1}\n", f(2), f(5));
    h := i32 fn(Day z) => match (z) { Mon => say("mon ", 1), _ => 2 };
    print("{0}{1}\n", h(k), h(j));
    if (match (k) { Sat | Sun => true, _ => false }) { print("free\n"); }
}
"#,
        concat!(
            "30 46\n",
            "146\n",
            "22\n",
            "2 m\n",
            "3\n",
            "3\n",
            "9\n",
            "1 30\n",
            "2 10\n",
            "mon 21\n",
            "free\n",
        ),
    );
}

#[test]
fn options_results_and_types_from_other_arms() {
    both(
        r#"
enum Day { Mon, Tue, Sat, Sun }
struct P { String name; i32 age; }
own P fn mk(string n, i32 a) { return P { name = own String::from(n), age = a }; }
struct D { i32 id; }
impl Drop for D { void fn drop(mut this) { print("-{0} ", this.id); } }
own D fn d(i32 i) { return D { id = i }; }

own T fn or2<T>(own Option<T> o, own T other) { return match (o) { Some(_) => other, None => other }; }
Result<i32, string> fn parse(string s) {
    n := match (i32::parse(s)) { Ok(v) => v, Err(e) => return Err(e) };
    return Ok(n * 2);
}
Result<i32, string> fn p2(string s) { return match (parse(s)) { Ok(v) => Ok(v + 1), Err(_) => Err("zle") }; }
void fn main() {
    k := Day::Sat;
    print("{0}\n", or2(Some(3), 4));
    print("{0}\n", or2<String>(None, own String::from("z")));
    print("{0} {1} {2}\n", parse("5").or(0), p2("6").or(0), p2("x").or(-1));
    u8 small = match (k) { Mon => 1, _ => 200 };
    i := match (k) { Mon => 0, _ => 2 };
    arr := [10, 20, 30];
    print("{0} {1}\n", small, arr[match (k) { Mon => 0, _ => 2 }]);
    print("{0}\n", arr[i]);
    mut s := own String::new();
    foreach (c in 0..3) {
        o1 := c % 2 == 0 ? Some(c) : None;
        q := match (o1) { Some(x) => x, None => continue };
        print("digit {0}\n", q);
    }
    s = match (k) { Mon => own String::from("m"), _ => own String::from("nm") };
    print("{0}\n", s);
    o := match (k) { Mon => own Some(own String::from("a")), _ => None };
    print("{0}\n", o);
    z := match (match (k) { Sat => Day::Sun, _ => Day::Mon }) { Sun => "ok", _ => "no" };
    print("{0}\n", z);
}
"#,
        concat!(
            "4\n",
            "z\n",
            "10 13 -1\n",
            "200 30\n",
            "30\n",
            "digit 0\n",
            "digit 2\n",
            "nm\n",
            "None\n",
            "ok\n",
        ),
    );
}

#[test]
fn match_in_constants_and_const_fn() {
    both(
        r#"
enum Day { Mon, Tue, Sat, Sun }
const Day TODAY = Day::Sat;
const i32 HOURS = match (TODAY) { Sat | Sun => 0, _ => 8 };
const i32 fn hours(Day d) { return match (d) { Sat | Sun => 1, _ => 8 }; }
static i32 H2 = hours(TODAY);
void fn main() {
    print("{0} {1}\n", HOURS, H2);
    mut a := 1;
    match (TODAY) { Mon => a = 5, _ => a += 6, }
    print("{0}\n", a);
}
"#,
        concat!(
            "0 1\n",
            "7\n",
        ),
    );
}

#[test]
fn arms_that_change_something() {
    both(
        r#"
enum K { Up, Down, Left, Fire(i32) }
struct Pos { i32 x; i32 y; }
void fn go(mut Pos p, K k, &mut i32 n) {
    match (k) {
        | Up => p.y -= 1,
        Down => p.y += 1,
        Left => p.x = 9,
        Fire(m) => *n <<= m,
    }
}
void fn main() {
    mut p := own Pos { x = 1, y = 1 };
    mut n := 3;
    go(mut p, K::Up, &mut n); go(mut p, K::Left, &mut n); go(mut p, K::Fire(2), &mut n);
    print("{0} {1} {2}\n", p.x, p.y, n);
    i := match (K::Up) { Up | Down => 1, _ => 2 };
    a := [5, 6, 7];
    print("{0}\n", a[i]);
}
"#,
        concat!(
            "9 0 12\n",
            "6\n",
        ),
    );
}

/// What was computed before the `match` is cleaned up when an arm leaves.
#[test]
fn arms_that_leave_in_the_middle_of_an_expression() {
    both(
        r#"
enum Day { Mon, Tue, Sat, Sun }
struct D { i32 id; }
impl Drop for D { void fn drop(mut this) { print("-{0} ", this.id); } }
own D fn d(i32 i) { return D { id = i }; }

void fn two(own D a, own D b) { print("two "); }
void fn twor(D a, i32 b) { print("twor{0} ", b); }
Day fn last(i32 i) { return i == 1 ? Day::Tue : Day::Mon; }
struct Pair { D a; D b; }
void fn f(Day k) {
    x := own d(1);
    two(own d(2), match (k) { Mon => own d(3), Tue => return, _ => own d(4) });
    print("end ");
}
void fn g(Day k) {
    foreach (i in 0..2) {
        t := own d(i);
        p := own Pair { a = own d(10 + i), b = match (k) { Mon => own d(20), _ => match (last(i)) { Tue => { continue; } _ => own d(30) } } };
        print("p{0} ", p.b.id);
    }
}
i32 fn h(Day k) {
    twor(d(5), match (k) { Mon => 1, _ => { return 7; } });
    return 8;
}
void fn main() {
    f(Day::Mon); print("\n"); f(Day::Tue); print("\n"); f(Day::Sat); print("\n");
    g(Day::Mon); print("\n"); g(Day::Sun); print("\n");
    print("{0}\n", h(Day::Mon)); print("{0}\n", h(Day::Tue));
    arr := own [own d(41), match (Day::Sun) { Mon => own d(42), _ => own d(43) }];
    print("{0}\n", arr[1].id);
}
"#,
        concat!(
            "two -3 -2 end -1 \n",
            "-2 -1 \n",
            "two -4 -2 end -1 \n",
            "p20 -10 -20 -0 p20 -11 -20 -1 p20 -12 -20 -2 \n",
            "p30 -10 -30 -0 -11 -1 p30 -12 -30 -2 \n",
            "twor1 -5 8\n",
            "-5 7\n",
            "43\n",
            "-41 -43 ",
        ),
    );
}

#[test]
fn generics_closures_loops_and_try_in_arms() {
    both(
        r#"
enum Day { Mon, Tue, Sat, Sun }
struct D { i32 id; }
impl Drop for D { void fn drop(mut this) { print("-{0} ", this.id); } }
own D fn d(i32 i) { return D { id = i }; }

trait Named { string fn name(this); i32 fn power(this) { return 1; } }
struct Jan { i32 n; }
impl Named for Jan { string fn name(this) { return "Jan"; } }
i32 fn use2<T>(T a, T b, Day k) where T : Named { c := match (k) { Mon => a, _ => b }; return c.power() + match (k) { Mon => 10, _ => c.power() }; }
own Option<T> fn first<T>(own T a, own T b, Day k) { return match (k) { Mon => Some(a), Tue => None, _ => Some(b) }; }
own String fn letters(i32 n) { mut s := own String::new(); foreach (i in 0..n) { s += "a"; } return s; }
own String fn join(Day k, i32 n) {
    return match (k) { Mon => letters(n), _ => String::from("b") };
}
Result<i32, string> fn sum(string a, Day k) {
    n := match (k) { Mon => try i32::parse(a), Tue => (try i32::parse(a)) * 2, _ => 0 };
    return Ok(n);
}
i32 fn apply<F>(F f, i32 x) where F : i32 Fn(i32) { return f(x); }
void fn main() {
    a := own Jan { n = 1 }; b := own Jan { n = 2 };
    print("{0}\n", use2(a, b, Day::Sun));
    print("{0} {1}\n", first(1, 2, Day::Sat), first<String>(own String::from("q"), own String::from("w"), Day::Mon));
    print("{0} {1}\n", join(Day::Mon, 3), join(Day::Tue, 3));
    print("{0} {1} {2} {3}\n", sum("5", Day::Mon).or(-1), sum("5", Day::Tue).or(-1), sum("x", Day::Mon).or(-1), sum("x", Day::Sat).or(-1));
    base := 100;
    k := Day::Tue;
    print("{0}\n", apply(i32 fn(i32 z) => match (k) { Mon => z, _ => z + base }, 5));
    q := i32 fn(i32 z) => z * base;
    print("{0}\n", match (k) { Mon => 0, _ => q(3) });
    mut o := own Some(own String::from("abc"));
    match (mut o) { Some(s) => s.append("d"), None => {}, }
    print("{0}\n", o);
    l := match (o) { Some(s) => s.len(), None => 0 };
    print("{0}\n", l);
    text := match (k) { Mon => own "x".toString(), Tue | Sat => own base.toString(), Sun => own String::from("") };
    print("{0}\n", text);
}
"#,
        concat!(
            "2\n",
            "Some(2) Some(q)\n",
            "aaaa b\n",
            "5 10 -1 0\n",
            "105\n",
            "300\n",
            "Some(abcd)\n",
            "4\n",
            "100\n",
        ),
    );
}

const DECLS: &str = r#"
enum Day { Mon, Tue, Sat }
enum S { A(i32), B(String), C(i32), E }
struct P { String name; i32 age; }
own P fn mk(i32 a) { return P { name = own String::from("x"), age = a }; }
own S fn ms() { return S::E; }
void fn two(P p, i32 n) { }
void fn log() { }
i32 fn bump(mut P p) { p.age += 1; return 1; }
void fn eat(own S s) { }
void fn eatP(own P s) { }
"#;

/// The body of `main` (with a `Day d`) is rejected with these errors.
fn main_err(body: &str, expected: &[&str]) {
    check_err(&format!("{DECLS}void fn main() {{ d := Day::Sat; {body} }}"), expected);
}

fn main_ok(body: &str) {
    let (ok, _, err) = flint("check", &format!("{DECLS}void fn main() {{ d := Day::Sat; {body} }}"));
    assert!(ok, "rejected:\n{err}");
}

#[test]
fn every_arm_gives_a_value_of_one_type() {
    main_err(r#"x := match (d) { Mon => 1, Tue => "a", _ => 2 };"#, &["every arm of `match` must give the same type", "this is `string`, the first arm gives `i32`"]);
    main_err(r#"i32 y = match (d) { Mon => 1, _ => "s" };"#, &["mismatched types", "expected `i32`, found `string`"]);
    main_err(r#"a := own mk(1); x := match (d) { Mon => a, _ => own mk(2) };"#, &["one arm of `match` borrows a variable and another one makes a new value", "this is a new value"]);
    main_err(r#"x := match (d) { Mon => { print("a"); } _ => 1 };"#, &["this arm gives no value, but the value of the `match` is used"]);
    main_err(r#"x := match (d) { _ => return };"#, &["no arm of this `match` gives a value", "every arm leaves"]);
    main_err(r#"x := match (d) { Mon => 1, Tue => 2 };"#, &["`match` must handle every variant of `Day`, missing: `Sat`"]);
}

#[test]
fn patterns_of_one_arm_give_the_same_names() {
    main_err(r#"n := match (ms()) { A(x) | C(y) => x, _ => 1 };"#, &["`x` is not given by the pattern `C`", "`A` gives `x`"]);
    main_err(r#"n := match (ms()) { A(x) | B(x) => 1, _ => 1 };"#, &["`x` has another type in the pattern `B`", "here `x` is `String`"]);
    main_err(r#"n := match (ms()) { E | C(z) => 1, _ => 1 };"#, &["`z` is not given by the pattern `E`"]);
    main_err(r#"match (d) { Mon | Mon => 1, _ => 2 }"#, &["variant `Mon` is handled twice"]);
    main_err(r#"match (d) { _ => 1, Mon | Tue => 2 }"#, &["this case is never reached"]);
    main_ok(r#"match (ms()) { A(x) | C(x) => print("{0}", x), B(_) | E => print("no"), }"#);
}

#[test]
fn ownership_and_borrows_in_arms() {
    main_err(r#"x := match (own ms()) { B(p) => p, _ => return };"#, &["the value of this arm borrows `p`, which ends with the arm", "`own p`"]);
    main_err(r#"x := match (own ms()) { A(i) => &i, _ => return };"#, &["the value of this arm borrows `i`, which ends with the arm", "give the value itself (`i`)"]);
    main_err(r#"x := match (own ms()) { B(t) => t, _ => return };"#, &["the value of this arm borrows `t`, which ends with the arm"]);
    main_err(r#"s := own ms(); x := match (s) { B(t) => t, _ => return }; eat(own s); print("{0}", x);"#, &["cannot give away `s` because it is borrowed"]);
    main_err(r#"a := own mk(1); x := match (d) { Mon => own a, _ => own mk(2) }; print("{0}", a.age);"#, &["`a` may have been given away"]);
    main_err(r#"a := own mk(1); foreach (i in 0..2) { x := match (d) { Mon => own a, _ => own mk(2) }; }"#, &["`a` may have been given away"]);
    main_ok(r#"a := own mk(1); foreach (i in 0..2) { x := match (d) { Mon => { eatP(own a); break; } _ => own mk(2) }; }"#);
    main_err(r#"mut b := own mk(3); r := match (d) { Mon => b, _ => b }; b.age = 4; print("{0}", r.age);"#, &["cannot change `b` because it is borrowed"]);
    main_err(r#"mut a := own mk(1); mut b := own mk(2); x := match (d) { Mon => mut a, _ => mut b }; print("{0}", a.age); x.age = 2;"#, &["cannot use `a` because it is lent for changing"]);
    main_err(r#"mut a := own mk(1); r := a; two(r, match (d) { Mon => bump(mut a), _ => 2 });"#, &["cannot lend `a` for changing because it is borrowed"]);
    main_ok(r#"mut a := own mk(1); r2 := a; m := match (r2.age > 1 ? Day::Mon : Day::Tue) { Mon => bump(mut a), _ => 2 };"#);
    main_err(r#"mut a := own mk(1); string n = match (d) { Mon => a.name, _ => "none" }; a.name = own String::new(); print("{0}", n);"#, &["cannot change `a.name` because it is borrowed"]);
    main_err(r#"x := match (d) { Mon => mk(1), _ => P { name = own String::from("q"), age = 1 } };"#, &["write `own mk(...)`", "write `own P { ... }`"]);
}

/// `{ ...; value }`: the last line of a block without `;` is the value of the arm.
#[test]
fn values_of_blocks() {
    both(
        r#"
enum Day { Mon, Tue, Sat }
struct P { String name; i32 age; }
struct D { i32 id; }
impl Drop for D { void fn drop(mut this) { print("-{0} ", this.id); } }
own D fn d(i32 i) { return D { id = i }; }
own P fn mk(i32 a) { return P { name = own String::from("Eva"), age = a }; }
void fn show(P p) { print("{0} ", p.name); }
own D fn give(Day k) {
    return match (k) { Mon => { x := own d(60); print("a "); x } _ => { d(61) } };
}
own String fn join(Day k, i32 n) {
    return match (k) {
        Mon => {
            mut s := own String::new();
            foreach (i in 0..<n) { s += "a"; }
            s
        }
        _ => String::from("b"),
    };
}
Result<i32, string> fn sum(string a, Day k) {
    n := match (k) { Mon => try i32::parse(a), Tue => { m := try i32::parse(a); m * 2 } _ => 0 };
    return Ok(n);
}
void fn main() {
    k := Day::Sat;
    s := match (k) { Sat => { print("hurá "); "sobota" } _ => "jiný" };
    print("{0}\n", s);
    x := match (k) { Sat => { t := own d(5); print("t{0} ", t.id); own t }, _ => own d(6) };
    print("x{0}\n", x.id);
    y := match (k) { Sat => { t := own d(7); u := own d(8); t.id + u.id } _ => 0 };
    print("y{0}\n", y);
    g := own give(Day::Mon);
    print("g{0}\n", g.id);
    a := own mk(30);
    b := own mk(40);
    who := match (k) { Sat => { print("b "); b } _ => a };
    show(who);
    show(match (k) { Sat => { q := 1; a } _ => b });
    // a `match` as the last line of a block, and another one in it
    n := match (k) {
        Mon => 1,
        _ => {
            z := y + 1;
            match (z > 3 ? Day::Mon : Day::Tue) {
                Mon => { w := z * 2; w }
                Tue => { return; }
                _ => 0,
            }
        }
    };
    print("{0}\n", n);
    mut total := 0;
    foreach (i in 0..<6) {
        total += match (i % 2 == 0 ? Day::Mon : Day::Sat) {
            Mon => { h := i * 10; if (h > 30) { break; } h }
            _ => { print("c "); continue; }
        };
    }
    print("{0} {1} {2} {3}\n", total, join(Day::Mon, 3), sum("5", Day::Tue).or(-1), sum("x", Day::Tue).or(-1));
    i := match (k) { Mon => { print("no"); 0 } _ => { print("yes "); 2 } };
    arr := [10, 20, 30];
    u8 small = match (k) { Mon => 1, _ => { v := 5; 200 } };
    print("{0} {1}\n", arr[i], small);
    f := i32 fn(i32 q) => match (k) { Mon => q, _ => { r := q * i32::parse("3").or(0); r + 1 } };
    print("{0}\n", f(5));
    o := match (k) { Mon => { print("n"); None } _ => { c := 4; Some(c) } };
    print("{0}\n", o);
}
"#,
        concat!(
            "hurá sobota\n",
            "t5 x5\n",
            "-8 -7 y15\n",
            "a g60\n",
            "b Eva Eva 32\n",
            "c c 20 aaa 10 -1\n",
            "yes 30 200\n",
            "16\n",
            "Some(4)\n",
            "-60 -5 ",
        ),
    );
}

#[test]
fn mistakes_in_blocks_with_a_value() {
    main_err(r#"x := match (d) { Mon => { print("a"); "sobota"; } _ => "b" };"#, &["the `;` after this value throws it away", "remove the `;`"]);
    main_err(r#"x := match (d) { Mon => { print("a"); } _ => 1 };"#, &["this arm gives no value", "`{ ...; value }`"]);
    main_err(r#"x := match (d) { Mon => { log(); match (d) { Mon => 1, _ => { 2; } } } _ => 1 };"#, &["the `;` after this value throws it away"]);
    main_err(r#"x := match (d) { Mon => { log(); 5 } _ => "s" };"#, &["every arm of `match` must give the same type"]);
    main_err(r#"x := match (d) { Mon => { p := own mk(1); p } _ => return };"#, &["the value of this arm borrows `p`, which ends with the arm", "`own p`"]);
    main_err(r#"x := match (d) { Mon => { a := 5; &a } _ => return };"#, &["give the value itself (`a`)"]);
    main_err(r#"x := match (d) { Mon => { log(); log() } _ => 1 };"#, &["this gives no value, but the value of the `match` is used"]);
    // Only the arms of a `match` whose value is used have it.
    main_err(r#"f := i32 fn() => { 5 };"#, &["missing `;`"]);
    main_err(r#"match (d) { Mon => { log(); 5 } _ => {} }"#, &["missing `;`"]);
    main_err(r#"x := match (d) { Mon => { if (1 < 2) { 5 } else { 6 } } _ => 1 };"#, &["missing `;`"]);
}

#[test]
fn what_cannot_be_written_in_arms() {
    main_err(r#"match (d) { Mon => { print("a") } _ => {} }"#, &["missing `;`"]);
    main_err(r#"mut i := 0; while (match (d) { Mon => break, _ => i < 3 }) { i += 1; }"#, &["`break` cannot be used in the head of a loop"]);
    main_err(r#"match (d) { Mon => 1 + 1 = 2, _ => {} }"#, &["this cannot be changed"]);
}

#[test]
fn returned_values_of_arms() {
    check_err(
        &format!("{DECLS}P fn f(P a, Day d) {{ b := own mk(1); return match (d) {{ Mon => a, _ => b }}; }} void fn main() {{}}"),
        &["cannot return a borrow of local variable `b`"],
    );
    check_err(
        &format!("{DECLS}own P fn f(Day d) {{ b := own mk(1); return match (d) {{ Mon => own b, _ => mk(2) }}; }} void fn main() {{}}"),
        &["`own` is not written at `return`"],
    );
    check_err(
        "enum K { A, B }\nconst i32 X = match (K::A) { A => { panic(\"no\"); } _ => 2 };\nvoid fn main() {}",
        &["an arm with statements cannot be used in the value of a global"],
    );
}

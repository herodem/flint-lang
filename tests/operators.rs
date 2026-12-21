//! Operator traits `Add`, `Sub`, ... `Neg`, `Not` for the plain operators on own types.


const TAG: &str = "operators";

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn strip(b: &[u8]) -> String {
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
}

fn have_clang() -> bool {
    Command::new("clang").arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
}

/// Runs a one-file program: (success, stdout, stderr).
fn run_mode(src: &str, interp: bool) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir: PathBuf = std::env::temp_dir().join(format!("flint_{}_test_{}_{n}", TAG, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("main.fl");
    std::fs::write(&file, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flint"));
    cmd.arg("run");
    if interp {
        cmd.arg("--interp");
    }
    let out = cmd.arg(&file).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (out.status.success(), strip(&out.stdout), strip(&out.stderr))
}

/// Runs the program in the interpreter and (with clang) natively: both must
/// succeed with the same output; gives the output.
fn run_ok(src: &str) -> String {
    let (ok, out, err) = run_mode(src, true);
    assert!(ok, "expected success, got:\n{err}");
    assert!(!err.contains("leak"), "memory leak:\n{err}");
    if have_clang() {
        let (nok, nout, nerr) = run_mode(src, false);
        assert!(!nerr.contains("not yet supported"), "native compiler fell back:\n{nerr}");
        assert!(nok, "native run failed:\n{nerr}");
        assert_eq!(out, nout, "native output differs");
    }
    out
}

/// A program that runs into a runtime error (in both): the interpreter's stderr.
#[allow(dead_code)]
fn run_fails(src: &str) -> String {
    let (ok, _, err) = run_mode(src, true);
    assert!(!ok, "expected a runtime error");
    if have_clang() {
        let (nok, _, nerr) = run_mode(src, false);
        assert!(!nok, "expected a native runtime error");
        assert!(!nerr.contains("not yet supported"), "native compiler fell back:\n{nerr}");
    }
    err
}

/// A program the checker rejects: its errors.
fn check_err(src: &str) -> String {
    let (ok, _, err) = run_mode(src, true);
    assert!(!ok, "expected an error");
    assert!(err.contains("error(s) found"), "expected a compile error, got:\n{err}");
    err
}


#[test]
fn copy_struct_with_operators() {
    let out = run_ok(r#"
copy struct Vec2 { f64 x; f64 y; }
impl Add<Vec2> for Vec2 { type Output = Vec2; Vec2 fn add(this, Vec2 other) { return Vec2 { x = this.x + other.x, y = this.y + other.y }; } }
impl Sub<Vec2> for Vec2 { type Output = Vec2; Vec2 fn sub(this, Vec2 other) { return Vec2 { x = this.x - other.x, y = this.y - other.y }; } }
impl Mul<f64> for Vec2 { type Output = Vec2; Vec2 fn mul(this, f64 k) { return Vec2 { x = this.x * k, y = this.y * k }; } }
impl Neg for Vec2 { type Output = Vec2; Vec2 fn neg(this) { return Vec2 { x = -this.x, y = -this.y }; } }
impl Equatable for Vec2 { bool fn equals(this, Vec2 other) { return this.x == other.x && this.y == other.y; } }
impl AddAssign<Vec2> for Vec2 { void fn addAssign(mut this, Vec2 other) { this.x += other.x; this.y += other.y; } }
void fn main() {
    a := Vec2 { x = 1.0, y = 2.0 };
    b := Vec2 { x = 3.0, y = 5.0 };
    c := a + b * 2.0 - a;
    println("{0}", c.x);
    println("{0}", c.y);
    d := -(a + b);
    println("{0}", d.x);
    println("{0}", (a + b).y);
    println("{0}", a + b == Vec2 { x = 4.0, y = 7.0 });
    mut e := a;
    e += b;
    println("{0}", e.y);
}
"#);
    assert_eq!(out, "6\n10\n-4\n7\ntrue\n7\n");
}

#[test]
fn move_type_operators_give_new_values() {
    let out = run_ok(r#"
use std::heap::String;
struct Name { String text; }
impl Add<Name> for Name {
    type Output = Name;
    own Name fn add(this, Name other) {
        return Name { text = this.text + " " + other.text };
    }
}
impl Not for Name {
    type Output = Name;
    own Name fn not(this) {
        return Name { text = "not " + this.text };
    }
}
void fn main() {
    a := own Name { text = own String::from("Jan") };
    b := own Name { text = own String::from("Novak") };
    c := a + b;
    println("{0}", c.text);
    println("{0}", (!a).text);
}
"#);
    assert_eq!(out, "Jan Novak\nnot Jan\n");
}

#[test]
fn bit_traits_on_flags() {
    let out = run_ok(r#"
copy struct Flags { u8 bits; }
impl BitOr<Flags> for Flags { type Output = Flags; Flags fn bitOr(this, Flags o) { return Flags { bits = this.bits | o.bits }; } }
impl BitAnd<u8> for Flags { type Output = bool; bool fn bitAnd(this, u8 mask) { return this.bits & mask != 0; } }
impl Shl<i32> for Flags { type Output = Flags; Flags fn shl(this, i32 n) { return Flags { bits = this.bits << n }; } }
impl Not for Flags { type Output = Flags; Flags fn not(this) { return Flags { bits = !this.bits }; } }
void fn main() {
    f := Flags { bits = 1 } | Flags { bits = 4 };
    println("{0}", f.bits);
    println("{0}", f & 4);
    println("{0}", f & 2);
    println("{0}", (f << 1).bits);
    println("{0}", (!f).bits);
}
"#);
    assert_eq!(out, "5\ntrue\nfalse\n10\n250\n");
}

#[test]
fn operator_trait_errors() {
    let err = check_err(r#"
copy struct V { i32 x; }
void fn main() {
    a := V { x = 1 };
    b := a + a;
}
"#);
    assert!(err.contains("`+` needs `Add` on `V`") && err.contains("impl Add<T> for V"), "{err}");
    let err = check_err(r#"
copy struct V { i32 x; }
void fn main() {
    a := V { x = 1 };
    b := -a;
}
"#);
    assert!(err.contains("`-` needs `Neg` on `V`"), "{err}");
    // Like Rust, `+=` does not fall back to `+`.
    let err = check_err(r#"
copy struct V { i32 x; }
impl Add<V> for V { type Output = V; V fn add(this, V o) { return V { x = this.x + o.x }; } }
void fn main() {
    mut a := V { x = 1 };
    a += a;
}
"#);
    assert!(err.contains("`+=` needs `AddAssign` on `V`") && err.contains("write `a = a + ...;`"), "{err}");
    let err = check_err(r#"
copy struct V { i32 x; }
impl Add<V> for V { type Output = void; void fn add(mut this, V o) { this.x += o.x; } }
impl Neg for V { type Output = V; V fn neg(this, i32 k) { return V { x = -this.x }; } }
impl Sub for V { type Output = V; V fn sub(this, V o) { return V { x = this.x - o.x }; } }
void fn main() { }
"#);
    assert!(err.contains("method `add` does not match trait `Add<V>`"), "{err}");
    assert!(err.contains("method `neg` does not match trait `Neg`"), "{err}");
    assert!(err.contains("`Sub` needs one type: the type of the right side"), "{err}");
    let err = check_err(r#"
struct N { i32 x; }
impl Add<N> for N { type Output = N; N fn add(this, N o) { return this; } }
void fn main() { }
"#);
    assert!(err.contains("method `add` does not match trait `Add<N>`"), "{err}");
}

#[test]
fn one_operator_from_several_impls() {
    // Like Rust: `v * 2.0` and `v * w` come from `Mul<f64>` and `Mul<Vec2>`,
    // chosen by the type of the right side.
    let out = run_ok(r#"
copy struct Vec2 { f64 x; f64 y; }
impl Mul<f64> for Vec2 { type Output = Vec2; Vec2 fn mul(this, f64 k) { return Vec2 { x = this.x * k, y = this.y * k }; } }
impl Mul<Vec2> for Vec2 { type Output = f64; f64 fn mul(this, Vec2 o) { return this.x * o.x + this.y * o.y; } }
struct Total { i32 n; }
impl AddAssign<i32> for Total { void fn addAssign(mut this, i32 v) { this.n += v; } }
copy struct Tens { i32 n; }
impl AddAssign<Tens> for Total { void fn addAssign(mut this, Tens o) { this.n += o.n * 10; } }
void fn main() {
    v := Vec2 { x = 1.0, y = 2.0 };
    w := v * 3.0;
    println("{0}", w.y);
    println("{0}", v * w);
    mut t := own Total { n = 1 };
    t += 2;
    t++;
    t += Tens { n = 1 };
    println("{0}", t.n);
}
"#);
    assert_eq!(out, "6\n15\n14\n");
    let err = check_err(r#"
copy struct V { f64 x; }
impl Mul<f64> for V { type Output = V; V fn mul(this, f64 k) { return V { x = this.x * k }; } }
impl Mul<V> for V { type Output = f64; f64 fn mul(this, V o) { return this.x * o.x; } }
void fn main() { v := V { x = 1.0 }; x := v * true; }
"#);
    assert!(err.contains("from several impls") && err.contains("none of them fits"), "{err}");
}

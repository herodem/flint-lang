//! Methods of the same name from several traits, and calls through the trait `Pilot::fly(h)`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes the files to a new folder.
fn project(files: &[(&str, &str)]) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("flint_same_names_test_{}_{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
    dir
}

/// Runs `flint <cmd>` on `main.fl` of the folder: (success, stdout, stderr without colors).
fn flint(dir: &Path, cmd: &str) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).args(cmd.split(' ')).arg(dir.join("main.fl")).output().unwrap();
    let strip = |b: &[u8]| {
        let mut out = String::new();
        let mut color = false;
        for c in String::from_utf8_lossy(b).replace("\r\n", "\n").chars() {
            match c {
                '\u{1b}' => color = true,
                'm' if color => color = false,
                _ if color => {}
                _ => out.push(c),
            }
        }
        out
    };
    (out.status.success(), strip(&out.stdout), strip(&out.stderr))
}

/// Runs the program in the interpreter and (when clang is there) natively; both must agree.
fn run_files(files: &[(&str, &str)]) -> String {
    let dir = project(files);
    let (ok, out, err) = flint(&dir, "run --interp");
    assert!(ok, "program failed:\n{err}");
    if Command::new(std::env::var("FLINT_CLANG").unwrap_or("clang".into())).arg("--version").output().is_ok() {
        let (ok, native, err) = flint(&dir, "run");
        assert!(ok, "native program failed:\n{err}");
        assert!(!err.contains("runs in the interpreter"), "not compiled natively:\n{err}");
        assert_eq!(native, out, "native output differs");
    }
    let _ = std::fs::remove_dir_all(&dir);
    out
}

/// Checks that the program is rejected and that every expected text is in the messages.
fn fails_files(files: &[(&str, &str)], expected: &[&str]) {
    let dir = project(files);
    let (ok, _, err) = flint(&dir, "check");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!ok, "expected an error");
    for e in expected {
        assert!(err.contains(e), "expected `{e}` in:\n{err}");
    }
}

fn run(src: &str) -> String {
    run_files(&[("main.fl", src)])
}

fn fails(src: &str, expected: &[&str]) {
    fails_files(&[("main.fl", src)], expected);
}

#[test]
fn methods_of_one_name() {
    let out = run(r#"use std::heap::{Box, List};
trait Pilot  { void fn fly(this); void fn up(mut this, i32 n); own Self fn make(); void fn twice(this) { this.fly(); this.fly(); } }
trait Wizard { void fn fly(this); own Self fn make(); void fn twice(this) { this.fly(); } i32 fn end(own this) { return 5; } }
struct Human { i32 h; }
impl Human { void fn fly(this) { println("mavam rukama"); } }
struct Bird { i32 h; }
enum Sky { Blue, Grey }
impl Pilot for Human { void fn fly(this) { println("letadlo"); } void fn up(mut this, i32 n) { this.h += n; } own Self fn make() { return Human { h = 1 }; } }
impl Wizard for Human { void fn fly(this) { println("koste"); } own Self fn make() { return Human { h = 100 }; } }
impl Pilot for Bird { void fn fly(this) { println("ptak"); } void fn up(mut this, i32 n) { } own Self fn make() { return Bird { h = 7 }; } }
impl Wizard for Sky { void fn fly(this) { println("obloha"); } Self fn make() { return Sky::Grey; } }
impl Pilot for i32 { void fn fly(this) { println("cislo {0}", this); } void fn up(mut this, i32 n) { } Self fn make() { return 7; } }
void fn pilot<T>(T t) where T : Pilot { t.fly(); t.twice(); }
void fn wizard<T>(T t) where T : Wizard { t.fly(); t.twice(); }
own T fn mk<T>() where T : Wizard { return T::make(); }
void fn both<T>(T t) where T : Wizard, Pilot { Pilot::fly(t); Wizard::fly(t); }
void fn main() {
    mut h := own Human { h = 1 };
    h.fly(); Pilot::fly(h); Wizard::fly(h); Pilot::up(mut h, 3); println("{0}", h.h);
    pilot(h); wizard(h); both(h);
    b := own Box<Bird>::new(own Bird { h = 1 });
    b.fly(); Pilot::fly(b);
    Bird b2 = own Bird::make(); println("{0}", b2.h);
    s := Sky::make(); s.fly(); Wizard::twice(s);
    Human m = own mk(); println("{0}", m.h);
    (5).fly(); println("{0}", i32::make());
    
    println("{0}", Wizard::end(own m));
}
"#);
    assert_eq!(out, r#"mavam rukama
letadlo
koste
4
letadlo
letadlo
letadlo
koste
koste
letadlo
koste
ptak
ptak
7
obloha
obloha
100
cislo 5
7
5
"#);
}

#[test]
fn tuples_and_generic_traits() {
    let out = run(r#"trait D { void fn d(this); } trait E { void fn d(this); }
impl<A, B> D for (A, B) { void fn d(this) { println("D"); } } impl E for (i32, i32) { void fn d(this) { println("E"); } }
void fn main() { (1, "a").d(); D::d((1, 2)); E::d((1, 2)); }
"#);
    assert_eq!(out, r#"D
D
E
"#);
}

#[test]
fn one_trait_with_several_arguments() {
    let out = run(r#"trait Conv<T> { T fn conv(this, T add); }
trait Other { void fn conv(this); }
struct A { i32 x; }
impl Conv<i32> for A { i32 fn conv(this, i32 add) { return this.x + add; } }
impl Conv<f64> for A { f64 fn conv(this, f64 add) { return 0.5 + add; } }
impl Other for A { void fn conv(this) { println("other"); } }
void fn main() { a := own A { x = 1 }; println("{0} {1}", Conv::conv(a, 2), Conv::conv(a, 1.5)); Other::conv(a); }
"#);
    assert_eq!(out, r#"3 2
other
"#);
}

#[test]
fn unclear_and_wrong_calls() {
    fails(r#"trait Pilot  { void fn fly(this); void fn up(mut this); own Self fn make(); }
trait Wizard { void fn fly(this); own Self fn make(); }
struct Human { i32 h; }
struct Fish { i32 h; }
impl Pilot for Human { void fn fly(this) { } void fn up(mut this) { } own Self fn make() { return Human { h = 1 }; } }
impl Wizard for Human { void fn fly(this) { } own Self fn make() { return Human { h = 100 }; } }
void fn both<T>(T t) where T : Wizard, Pilot { t.fly(); }
void fn main() {
    mut h := own Human::make();
    h.fly(); Pilot::up(h); Pilot::make(); Pilot::fly(own Fish { h = 1 }); Pilot::fly(); Pilot::walk(h);
    h.fly;
}
"#, &[r#"`T` has a method `fly` from several traits: `Pilot`, `Wizard`"#, r#"`Human` has a method `make` from several traits"#, r#"`Human` has a method `fly` from several traits"#, r#"`Pilot::up` takes `mut this`"#, r#"`Pilot::make` does not take `this`"#, r#"`Fish` does not have the trait `Pilot`"#, r#"`Pilot::fly` needs the value as its first argument"#, r#"trait `Pilot` has no method `walk`"#, r#"9 error(s) found"#]);
}

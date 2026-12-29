//! Tests of the proofs (`prove.rs`): indexes, `req` and `ens` are proven when the
//! program is compiled. The tests run with every solver found (cvc5, Z3; `FLINT_SOLVER`
//! chooses one) and are skipped without any.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Writes `src` to a temporary `.fl` file and runs `flint <cmd>` on it.
/// Returns (success, stdout, stderr without colors).
fn flint(cmd: &str, src: &str) -> (bool, String, String) {
    flint_with(None, cmd, src)
}

fn flint_with(solver: Option<&str>, cmd: &str, src: &str) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let path: PathBuf = std::env::temp_dir().join(format!("flint_prove_test_{}_{n}.fl", std::process::id()));
    std::fs::write(&path, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint"))
        .args(cmd.split(' '))
        .envs(solver.map(|s| ("FLINT_SOLVER", s)))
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

fn works(solver: &str) -> bool {
    Command::new(solver).arg("--version").output().is_ok()
}

/// The solvers to test with.
fn solvers() -> Vec<String> {
    match std::env::var("FLINT_SOLVER") {
        Ok(s) => vec![s],
        Err(_) => ["cvc5", "z3"].iter().filter(|s| works(s)).map(|s| s.to_string()).collect(),
    }
}

fn have_solver() -> bool {
    !solvers().is_empty()
}

fn have_clang() -> bool {
    let clang = std::env::var("FLINT_CLANG").unwrap_or("clang".into());
    Command::new(clang).arg("--version").output().is_ok()
}

/// Everything in `src` is proven and it prints `want`, natively and interpreted.
#[track_caller]
fn proven(src: &str, want: &str) {
    for solver in solvers() {
        let (ok, out, err) = flint_with(Some(&solver), "run --interp", src);
        assert!(ok, "{solver}: {err}");
        assert_eq!(out, want);
    }
    if have_solver() && have_clang() {
        let (ok, out, err) = flint("run", src);
        assert!(ok, "{err}");
        assert_eq!(out, want);
    }
}

/// Every function marked `// NO: text` has an error with the text on its line, and
/// there are no others.
#[track_caller]
fn refused(src: &str) {
    for solver in solvers() {
        refused_by(&solver, src);
    }
}

#[track_caller]
fn refused_by(solver: &str, src: &str) {
    let (ok, _, err) = flint_with(Some(solver), "check", &format!("{src}\nvoid fn main() {{ }}\n"));
    assert!(!ok, "{solver}: everything was proven");
    let mut want: Vec<(usize, &str)> = src.lines().enumerate().filter_map(|(i, l)| Some((i + 1, l.split_once("// NO: ")?.1))).collect();
    let mut found: Vec<(usize, String)> = Vec::new();
    let mut lines = err.lines();
    while let Some(l) = lines.next() {
        if let Some(msg) = l.strip_prefix("Error: ") {
            let place = lines.next().unwrap_or("");
            let line = place.rsplit(':').nth(1).and_then(|n| n.parse().ok()).unwrap_or(0);
            found.push((line, msg.to_string()));
        }
    }
    want.sort();
    found.sort();
    let same = want.len() == found.len() && want.iter().zip(&found).all(|(w, f)| w.0 == f.0 && f.1.contains(w.1));
    assert!(same, "{solver} wanted: {want:#?}\nfound: {found:#?}");
}

/// Loops, `$`, slices, binary search, functions with `ens`, functions proven on demand.
#[test]
fn proves_ordinary_code() {
    proven(r#"
i32 fn at(i32[] a, usize i) req i < a.len {
    return a[i];
}
i32 fn sum(i32[] a) req true {
    mut i32 s = 0;
    for (mut usize i = 0; i < a.len; i++) { s += a[i]; }
    return s;
}
i32 fn sumDown(i32[] a) req true {
    mut i32 s = 0;
    mut usize i = a.len;
    while (i > 0) { i -= 1; s += a[i]; }
    return s;
}
i32 fn last(i32[] a) req a.len > 0 { return a[$] + a[0]; }
bool fn has(i32[] a, i32 x) req true {
    mut usize lo = 0;
    mut usize hi = a.len;
    while (lo < hi) {
        usize mid = lo + (hi - lo) / 2;
        if (a[mid] == x) { return true; }
        if (a[mid] < x) { lo = mid + 1; } else { hi = mid; }
    }
    return false;
}
usize fn smaller(usize a, usize b) ens result <= a, result <= b { return a < b ? a : b; }
void fn swap(mut i32[] a, usize i, usize j) req i < a.len, j < a.len {
    i32 t = a[i]; a[i] = a[j]; a[j] = t;
}
void fn sort(mut i32[] a) req true {
    for (mut usize i = 0; i < a.len; i++) {
        for (mut usize j = i + 1; j < a.len; j++) {
            if (a[j] < a[i]) { swap(mut a, i, j); }
        }
    }
}
i32 fn both(i32[] a, i32[] b) req true {
    usize n = smaller(a.len, b.len);
    mut i32 s = 0;
    foreach (i in 0..<n) { s += a[i] * b[i]; }
    foreach (x in a) { s += x; }
    if (a.len > 3) { i32[] m = a[1..3]; s += m[2]; s += a[1..$][0]; }
    return s;
}
i32 fn helper(i32[4] t, usize i) { return i < 4 ? t[i] : 0; }
i32 fn uses(usize i) req true { return helper([1, 2, 3, 4], i); }
void fn main() {
    mut i32[5] a = [5, 3, 4, 1, 2];
    sort(mut a);
    println("{0} {1} {2} {3} {4}", a[0], sum(a), sumDown(a), last(a), has(a, 4));
    println("{0} {1} {2}", at(a, 2), both(a, a), uses(3));
}
"#, "1 15 15 6 true\n3 76 4\n");
}

/// Structs, fields, `mut` parameters, casts, `&` and `%`, arrays in arrays.
#[test]
fn proves_structs_and_numbers() {
    proven(r#"
struct P { &i32[] data; usize n; }
struct Ring { u8[16] buf; usize head; usize len; }
impl Ring {
    void fn push(mut this, u8 b) req this.head < 16 ens this.head < 16 {
        this.buf[this.head] = b;
        this.head = this.head + 1 == 16 ? 0 : this.head + 1;
        if (this.len < 16) { this.len += 1; }
    }
    u8 fn get(this, usize i) req i < 16 { return this.buf[i]; }
}
i32 fn viaStruct(P p) req p.n <= p.data.len {
    mut i32 s = 0;
    for (mut usize i = 0; i < p.n; i++) { s += p.data[i]; }
    return s;
}
void fn bump(mut usize x) ens x < 10 { x = 3; }
i32 fn afterBump(i32[10] a) req true {
    mut usize i = 0;
    bump(mut i);
    return a[i];
}
void fn fill(mut u8[] b, u8 v) req true { foreach (mut x in b) { x = v; } }
T fn first<T>(T[] a) where T : Copy req a.len > 0 { return a[0]; }
i32 fn grid(i32[3][4] m) req true {
    mut i32 s = 0;
    foreach (r in (usize)0..<3) { foreach (c in (usize)0..<4) { s += m[r][c]; } }
    return s;
}
usize fn idx(u8 b) ens result < 256 { return (usize)b; }
u8 fn table(u8[256] t, u8 b) req true { return t[idx(b)]; }
u8 fn mask(u8[16] t, usize b) req true { return t[b & 15]; }
u8 fn modu(u8[16] t, usize b) req true { return t[b % 16]; }
usize fn count(i32[] a, i32 x) ens result <= a.len {
    mut usize n = 0;
    mut usize i = 0;
    while (i < a.len) { if (a[i] == x) { n++; } i++; }
    return n;
}
void fn main() { 
  mut Ring r = own Ring { buf = [0; 16], head = 0, len = 0 };
  for (mut i32 i = 0; i < 20; i++) { r.push((u8)i); }
  println("{0} {1} {2}", r.get(3), r.get(4), first([7, 8]));
  println("{0} {1} {2}", grid([[1; 4]; 3]), afterBump([4; 10]), count([1, 2, 1], 1));
}
"#, "19 4 7\n12 4 2\n");
}

/// Nested loops and sorting in place.
#[test]
fn proves_sorting() {
    proven(r#"
struct M { i32[8][8] v; usize n; }
void fn mul(i32[8][8] a, i32[8][8] b, mut i32[8][8] c) req true {
    for (mut usize i = 0; i < 8; i++) {
        for (mut usize j = 0; j < 8; j++) {
            mut i32 s = 0;
            for (mut usize k = 0; k < 8; k++) { s += a[i][k] * b[k][j]; }
            c[i][j] = s;
        }
    }
}
void fn deep(mut u8[] a) req a.len >= 64 {
    mut usize p = 0;
    for (mut usize i = 0; i < 4; i++) {
      for (mut usize j = 0; j < 4; j++) {
        for (mut usize k = 0; k < 4; k++) {
          for (mut usize l = 0; l < 4; l++) {
            if (p < a.len) { a[p] = 1; p++; }
            a[i * 16 + j * 4 + k] = (u8)l;
          }
        }
      }
    }
}
void fn insertion(mut i32[] a) req true {
    for (mut usize i = 1; i < a.len; i++) {
        mut usize j = i;
        while (j > 0 && a[j - 1] > a[j]) {
            i32 t = a[j]; a[j] = a[j - 1]; a[j - 1] = t;
            j--;
        }
    }
}
usize fn part(mut i32[] a) req a.len > 0 ens result < a.len {
    i32 p = a[$];
    mut usize s = 0;
    for (mut usize i = 0; i < a.len - 1; i++) {
        if (a[i] < p) { i32 t = a[i]; a[i] = a[s]; a[s] = t; s++; }
    }
    i32 t = a[s]; a[s] = a[$]; a[$] = t;
    return s;
}
void fn quick(mut i32[] a) req true {
    if (a.len < 2) { return; }
    usize p = part(mut a);
    if (p > 0) { quick(mut a[0..<p]); }
    if (p < a.len - 1) { quick(mut a[p + 1..$]); }
}
void fn copyTo(mut u8[] d, u8[] s) req d.len >= s.len { for (mut usize i = 0; i < s.len; i++) { d[i] = s[i]; } }
void fn reverse(mut i32[] a) req true {
    if (a.len == 0) { return; }
    mut usize i = 0; mut usize j = a.len - 1;
    while (i < j) { i32 t = a[i]; a[i] = a[j]; a[j] = t; i++; j--; }
}
void fn main() { mut i32[6] a = [4, 2, 9, 1, 7, 3]; quick(mut a); println("{0} {1} {2}", a[0], a[3], a[5]); reverse(mut a); println("{0}", a[0]); insertion(mut a); println("{0}", a[0]);
  mut u8[4] d = [0; 4]; copyTo(mut d, [1,2,3]); println("{0}", d[2]); }
"#, "1 4 9\n9\n1\n3\n");
}

/// Multiplied and divided indexes: a picture, a heap, merging, a table with a scale.
#[test]
fn proves_harder_indexes() {
    proven(r#"
void fn pixel_px(mut u8[] b, usize w, usize h, usize x, usize y) req b.len == w * h, x < w, y < h { b[y * w + x] = 1; }
void fn fillRect_fr(mut u8[] b, usize w, usize h) req b.len == w * h { for (mut usize y = 0; y < h; y++) { for (mut usize x = 0; x < w; x++) { b[y * w + x] = 1; } } }
u8 fn div2_d(u8[] b, usize i, usize n) req n > 0, i < b.len { return b[i / n]; }
u8 fn mod2_d(u8[] b, usize i) req b.len > 0 { return b[i % b.len]; }
bool fn bits_bit(u8[] b, usize i) req i < b.len * 8 { return (b[i / 8] >> (u8)(i % 8)) & 1 == 1; }
void fn heap_sift(mut i32[] a) req true { mut usize i = 0; while (i * 2 + 1 < a.len) { mut usize c = i * 2 + 1; if (c + 1 < a.len && a[c + 1] > a[c]) { c++; } if (a[c] <= a[i]) { return; } i32 t = a[i]; a[i] = a[c]; a[c] = t; i = c; } }
void fn up_up(mut i32[] a) req a.len > 0 { mut usize i = a.len - 1; while (i > 0) { usize p = (i - 1) / 2; if (a[p] >= a[i]) { return; } i32 t = a[p]; a[p] = a[i]; a[i] = t; i = p; } }
void fn merge2_m(i32[] a, i32[] b, mut i32[] o) req o.len >= a.len + b.len { mut usize i = 0; mut usize j = 0; while (i < a.len && j < b.len) { if (a[i] < b[j]) { o[i + j] = a[i]; i++; } else { o[i + j] = b[j]; j++; } } while (i < a.len) { o[i + j] = a[i]; i++; } while (j < b.len) { o[i + j] = b[j]; j++; } }
i32 fn signed_s(i32[21] t, i32 v) req v >= -10, v <= 10 { return t[(usize)(v + 10)]; }
u8 fn scale_s(u8[256] t, u32 v) req v <= 4095 { return t[(usize)(v * 255 / 4095)]; }
u8 fn scaleN_s(u8[] t, usize v, usize m) req t.len > 0, m > 0, v < m { return t[v * t.len / m]; }
usize fn gcd_g(usize a, usize b) req b > 0 ens result > 0, result <= b { mut usize x = a; mut usize y = b; while (x % y != 0) { usize t = x % y; x = y; y = t; } return y; }
usize fn cube(usize a, usize b, usize c) req a > b, b > c ens result > 0 { return a * a * a - b * b * b + c; }
usize fn hash(u8[] s, usize n) req n > 0 ens result < n { mut u64 h = 5381; foreach (c in s) { h = (h * 33 ^ (u64)c) % 1000003; } return (usize)h % n; }
void fn main() { println("ok"); }
"#, "ok\n");
}

/// Generic functions, enums, `Option`, methods with `mut this`, a loop that keeps `req`.
#[test]
fn proves_generics_enums_and_methods() {
    proven(r#"
use std::heap::{List, Box};
i32 fn at(i32[] a, usize i) req i < a.len { return a[i]; }
i32 fn viaValue(i32 fn(i32[], usize) f, usize i) { return f([1, 2, 3], i); }
T fn pick<T>(T[] a, usize i) where T : Copy req i < a.len ens i < a.len { return a[i]; }
usize fn arr<T, usize N>(T[N] a) req N > 2 { foreach (x in a) { } i32 q = 0; return N; }
i32 fn fixed<usize N>(i32[N] a) req N > 2 { return a[2]; }
enum Shape { Dot, Line(usize), Box { usize w, usize h } }
usize fn size(Shape s) ens true {
    match (s) { Dot => { return 0; } Line(n) => { return n; } Box { w, h } => { return w; } }
}
Option<i32> fn get(i32[] a, usize i) req true { if (i < a.len) { return Some(a[i]); } return None; }
i32 fn getOr(i32[] a, usize i) req true { return get(a, i).or(0); }
Result<i32, string> fn parse(string t) { return Ok(1); }
struct Buf { u8[8] d; usize n; }
impl Buf {
    own Buf fn make() ens result.n == 0 { return Buf { d = [0; 8], n = 0 }; }
    bool fn add(mut this, u8 b) req this.n <= 8 ens this.n <= 8 {
        if (this.n == 8) { return false; }
        this.d[this.n] = b; this.n++; return true;
    }
    u8 fn sum(this) req this.n <= 8 { mut u8 s = 0; foreach (i in (usize)0..<this.n) { s ^= this.d[i]; } return s; }
}
u8 fn useBuf() req true {
    mut Buf b = own Buf::make();
    b.add(1); b.add(2);
    foreach (i in 0..<20) { b.add(3); }
    return b.sum();
}
void fn main() {
    println("{0} {1} {2} {3}", at([1, 2], 1), viaValue(at, 2), pick([1.5, 2.5], 1), fixed([1, 2, 3, 4]));
    println("{0} {1} {2}", size(Shape::Line(4)), getOr([5, 6], 1), useBuf());
    mut l := own List<i32>::new(); l.push(4); l.push(5);
    println("{0}", at(l, 1));
}
"#, "2 3 2.5 3\n4 6 3\n5\n");
}

/// What can go wrong is found.
#[test]
fn refuses_what_can_go_wrong() {
    refused(r#"
i32 fn at(i32[] a, usize i) req true { return a[i]; } // NO: `i` is in range
i32 fn off(i32[] a) req true {
    mut i32 s = 0;
    for (mut usize i = 0; i <= a.len; i++) { s += a[i]; } // NO: `i` is in range
    return s;
}
i32 fn last(i32[] a) req true { return a[$]; } // NO: `$` is in range
i32 fn next(i32[] a, usize i) req i < a.len { return a[i + 1]; } // NO: `i + 1` is in range
i32 fn help(i32[] a) { return a[0]; } // NO: `0` is in range
i32 fn callsHelp(i32[] a) req true { return help(a); }
i32 fn callsNext(i32[] a) req true { return next(a, 3); } // NO: `i < a.len` holds for this call of `next`
usize fn wrong(usize a) ens result > a { return a; } // NO: `result > a` holds when `wrong` returns
i32[] fn part(i32[] a) req a.len > 2 { return a[1..3]; } // NO: inside the array
void fn hello() req true { println("x"); } // NO: `println` is not one
"#);
}

/// A value that something else changed (a loop, a borrow, a pointer, a call, a `static
/// mut`), numbers that wrap or are negative, and conditions known only on one way.
#[test]
fn refuses_values_changed_elsewhere() {
    refused(r#"
void fn set(mut usize x) { x = 100; }
void fn setP(mut usize x) req true { x = 100; }
struct W { usize i; }
struct H { &'a mut W w; }
i32 fn a1(i32[10] a) req true { mut usize i = 0; setP(mut i); return a[i]; } // NO: cannot prove
i32 fn a2(i32[10] a) req true { mut W w = own W { i = 0 }; mut W v = mut w; v.i = 50; return a[w.i]; } // NO: cannot prove
i32 fn a3(i32[10] a) req true { mut usize i = 0; mut usize j = 0; while (j < 5) { j++; i = i + 3; } return a[i]; } // NO: cannot prove
i32 fn a4(i32[10] a, u8 k) req true { return a[(usize)k]; } // NO: cannot prove
i32 fn a5(i32[10] a, i32 k) req k < 10 { return a[(usize)k]; } // NO: cannot prove
i32 fn a6(i32[] a) req true { i32[] s = a[1..<a.len]; return 0; } // NO: cannot prove
i32 fn a7(i32[] a, i32[] b) req a.len == 3 { mut i32[] c = a; c = b; return c[1]; } // NO: cannot prove
i32 fn a8(i32[10] a) req true { mut usize i = 0; for (;;) { if (i > 9) { break; } i++; } return a[i]; } // NO: cannot prove
i32 fn a9(i32[10] a) req true { mut usize i = 20; mut usize n = 0; do { n++; if (n == 3) { continue; } i = 1; } while (n < 3); foreach (q in 0..<n) { i = 99; } return a[i]; } // NO: cannot prove
i32 fn b1(i32[10] a) req true { usize i = 0; usize k = i - 1 + 1; return a[k + 10]; }
i32 fn b2(i32[10] a, usize k) req true { bool x = k < 10 || a[k] == 1; return 0; } // NO: cannot prove
i32 fn b3(i32[10] a, usize k) req a[k] == 1, k < 10 { return 0; } // NO: cannot prove
i32 fn b4(i32[10] a) req true { unsafe { mut usize i = 0; *mut usize p = &mut i; *p = 50; return a[i]; } } // NO: cannot prove
usize fn b5(mut usize x) ens x < 5 { x = 4; x++; return 1; } // NO: cannot prove
static mut usize G = 0;
i32 fn b6(i32[10] a) req true { unsafe { G = 1; return a[G]; } } // NO: cannot prove
i32 fn b7(i32[10] a, i32 x) req true { return a[(usize)(u8)x % 11]; } // NO: cannot prove
i32 fn b8(i32[10] a, i32 x) req true { return a[(usize)(-x % 10)]; } // NO: cannot prove
i32 fn b9(i32[10] a, usize x) req true { return a[(x << 1) & 31]; } // NO: cannot prove
"#);
    refused(r#"
use std::sync::Atomic;
struct S { usize i; }
void fn poke(mut S s) ens true { s.i = 70; }
void fn chg(mut usize i) ens true { i = 70; }
i32 fn g1(i32[8] a) req true { mut S s = own S { i = 1 }; poke(mut s); return a[s.i]; } // NO: cannot prove
i32 fn g2(i32[8] a) req true { mut usize i = 1; mut f := void fn(usize k) => { i = k; }; return a[i]; } // NO: cannot prove
i32 fn g3(i32[8] a, usize[4] b) req true { mut usize s = 0; foreach (x in b) { s = x; } return a[s]; } // NO: cannot prove
i32 fn g4(i32[8] a, bool c) req true { mut usize i = 9; if (c) { i = 2; } return a[i]; } // NO: cannot prove
i32 fn g5(i32[8] a, Option<usize> o) req true { match (o) { Some(k) => { return a[k]; } None => { return 0; } } } // NO: cannot prove
usize fn rec(usize n) ens result < 8 { if (n == 0) { return 0; } return rec(n - 1) + 1; } // NO: cannot prove
i32 fn g7(mut usize[] a, i32[8] b) req a.len > 2 { a[0] = 3; mut usize[] c = mut a[0..1]; c[0] = 9; return b[a[0]]; } // NO: cannot prove
i32 fn g8(mut usize[] a, i32[8] b) req a.len > 2 { a[0] = 3; foreach (mut x in a) { x = 20; } return b[a[0]]; } // NO: cannot prove
i32 fn g9(mut usize[2][2] m, i32[8] b) req true { m[0][0] = 3; m[1][0] = 77; return b[m[1][0]]; } // NO: cannot prove
i32 fn h1(i32[8] b) req true { mut usize i = 3; mut usize j = 0; while (j < 3) { chg(mut i); j++; } return b[i]; } // NO: cannot prove
i32 fn h2(i32[8] b) req true { mut (usize, usize) t = (1, 2); t.1 = 50; return b[t.1]; } // NO: cannot prove
i32 fn h3(i32[8] b, u8 x) req x > 200 { u8 y = (u8)((u32)x + 100); return b[(usize)(y - 45)]; } // NO: cannot prove
"#);
}

/// The same through `foreach (mut x in a)`, `&mut`, `&raw mut`, a generic `mut T`, and
/// `N` of another function.
#[test]
fn refuses_values_changed_through_borrows() {
    refused(r#"
i32 fn k1(mut usize[] a, i32[8] b) req a.len > 0, a[0] < 5 { foreach (mut x in a) { x = 20; } return b[a[0]]; } // NO: cannot prove
i32 fn k2(mut usize[] a, i32[8] b) req a.len > 0, a[0] < 5 { foreach (mut x in a) { x = 20; break; } return b[a[0]]; } // NO: cannot prove
void fn setTo<T>(mut T a, own T b) req true { a = own b; }
i32 fn k3(i32[8] b) req true { mut usize i = 0; setTo(mut i, 50); return b[i]; } // NO: cannot prove
i32 fn k4(mut usize[4] a, i32[8] b) req true { unsafe { a[0] = 3; p := &mut a[0]; *p = 200; return b[a[0]]; } } // NO: cannot prove
i32 fn k5(i32[8] b) req true { mut usize i = 0; unsafe { *mut usize p = &raw mut i; *p = 50; } return b[i]; } // NO: cannot prove
i32 fn k6(i32[8] b) req true { mut usize i = 0; r := &mut i; *r = 50; return b[i]; } // NO: cannot prove
void fn viaRef(&mut usize r) req true { *r = 50; }
i32 fn k7(i32[8] b) req true { mut usize i = 0; viaRef(&mut i); return b[i]; } // NO: cannot prove
T fn lastOf<T, usize N>(T[N] a) where T : Copy req N > 0 ens a.len == N { return a[N - 1]; }
i32 fn k8<usize N>(i32[N] a) req N > 5 { i32 q = lastOf([1, 2]); i32[2] c = [1, 2]; return c[N - 4]; } // NO: cannot prove
usize fn bump(mut usize i) ens i <= 100 { i = 9; return 0; }
i32 fn m1(i32[8] b) req true { mut usize i = 0; bump(mut i); return b[i]; } // NO: cannot prove
i32 fn m2(i32[8] b) req true { mut usize i = 0; mut bool go = true; while (go) { if (i == 7) { go = false; } i++; } return b[i]; } // NO: cannot prove
i32 fn m3(i32[8] b, usize n) req n < 8 { mut usize i = n; for (mut usize k = 0; k < 3; k++) { if (i > 0) { i--; continue; } i = 8; break; } return b[i]; } // NO: cannot prove
"#);
}

/// The conditions themselves must be safe to compute.
#[test]
fn indexes_in_conditions_are_proven() {
    refused("void fn f(mut i32[] a) req a.len > 0 ens a[0] == 1 { a[0] = 1; }\nvoid fn g(i32[] a) req a[0] == 1 { } // NO: `0` is in range");
}

const CHECKED: &str = r#"
i32 fn at(i32[] a, usize i) req i < a.len { return a[i]; }
i32 fn ask(i32[] a, usize i) {
    return at(a, i);
}
void fn main() {
    println("{0}", ask([1, 2, 3], 2));
    println("{0}", ask([1, 2, 3], 3));
}
"#;

/// An ordinary function may call without a proof: `req` is checked, and the error is
/// at the call.
#[test]
fn unproven_calls_are_checked_when_run() {
    if !have_solver() {
        return;
    }
    let (ok, out, err) = flint("run --interp", CHECKED);
    assert!(!ok);
    assert_eq!(out, "3\n");
    assert!(err.contains("`at` needs `i < a.len`") && err.contains(".fl:4:12"), "{err}");
    if have_clang() {
        let (ok, out, err) = flint("run", CHECKED);
        assert!(!ok);
        assert_eq!(out, "3\n");
        assert!(err.contains("`at` needs `i < a.len`") && err.contains(".fl:4:12"), "{err}");
    }
}

/// Builds `src` in a folder of its own and gives the folder.
fn build(src: &str, args: &[&str]) -> (PathBuf, bool, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("flint_prove_build_{}_{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.fl"), src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).arg("build").arg(dir.join("main.fl")).args(args).output().unwrap();
    (dir, out.status.success(), String::from_utf8_lossy(&out.stderr).to_string())
}

/// The LLVM code of one function.
fn code_of(ll: &str, name: &str) -> String {
    let at = ll.find(&format!("@\"fl.{name}\"(")).map(|i| ll[..i].rfind("define").unwrap()).unwrap();
    ll[at..].split("\n}\n").next().unwrap().to_string()
}

/// A proven index has no check, a proven call says so, and the rest is as before.
#[test]
fn proven_code_has_no_checks() {
    if !have_solver() || !have_clang() {
        return;
    }
    let (dir, ok, err) = build(
        "i32 fn at(i32[] a, usize i) req i < a.len { return a[i]; }\n\
         i32 fn sure(i32[] a) req a.len > 1 { return at(a, 1) + a[0..1][0]; }\n\
         i32 fn plain(i32[] a, usize i) { return a[i]; }\n\
         i32 fn unsure(i32[] a, usize i) { return at(a, i); }\n\
         void fn main() { println(\"{0} {1} {2}\", sure([1, 2]), plain([1], 0), unsure([1], 0)); }\n",
        &[],
    );
    assert!(ok, "{err}");
    let ll = std::fs::read_to_string(dir.join("build/main.ll")).unwrap();
    assert!(!code_of(&ll, "at").contains("flint_panic_index"));
    let sure = code_of(&ll, "sure");
    assert!(!sure.contains("flint_panic_index") && !sure.contains("flint_panic_slice") && sure.contains("ptr null)"), "{sure}");
    assert!(code_of(&ll, "plain").contains("flint_panic_index"));
    assert!(!code_of(&ll, "unsure").contains("ptr null)"));
}

/// A solver is needed only by a program with contracts.
#[test]
fn solver_is_needed_only_for_contracts() {
    let run = |src: &str| {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!("flint_prove_no_solver_{}_{n}.fl", std::process::id()));
        std::fs::write(&path, src).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_flint")).args(["run", "--interp"]).arg(&path).env("FLINT_SOLVER", "/nonexistent/z3").output().unwrap();
        (out.status.success(), String::from_utf8_lossy(&out.stderr).to_string())
    };
    assert!(run("void fn main() { i32[2] a = [1, 2]; println(\"{0}\", a[1]); }").0);
    let (ok, err) = run("i32 fn at(i32[] a, usize i) req i < a.len { return a[i]; }\nvoid fn main() { }");
    assert!(!ok);
    assert!(err.contains("no solver was found") && err.contains("/nonexistent/z3"), "{err}");
}

/// `#[proof(trusted)]`: the contract is believed; `req` is proven or checked at the call.
#[test]
fn trusted_functions() {
    if !have_solver() {
        return;
    }
    let src = "extern \"C\" {\n\
        #[proof(trusted)] i32 fn abs(i32 x) req x > -100, x < 100 ens result >= 0, result < 100;\n\
        i32 fn labs(i32 x);\n\
        }\n\
        #[proof(trusted)] usize fn small() ens result < 3 { println(\"small\"); return 2; }\n\
        i32 fn look(i32[100] a, i32 x) req x > -5, x < 5 { unsafe { return a[(usize)abs(x)] + a[small()]; } }\n\
        extern \"C\" i32 fn next(i32 x) req x > 0, x < 9 ens result > 1 { return x + 1; }\n\
        void fn main() {\n\
        println(\"{0} {1}\", look([4; 100], -3), next(1));\n\
        mut i32 n = 99; n += 1;\n\
        unsafe { println(\"{0}\", abs(n)); }\n\
        }\n";
    let (ok, out, err) = flint("check --trusted", src);
    assert!(ok, "{err}");
    assert!(out.contains("2 function(s) trusted") && out.contains("abs (C) req x > -100, x < 100 ens result >= 0, result < 100") && out.contains("small ens result < 3"), "{out}");
    if have_clang() {
        let (ok, out, err) = flint("run", src);
        assert!(!ok);
        assert_eq!(out, "small\n8 2\n");
        assert!(err.contains("`abs` needs `x < 100`") && err.contains(".fl:11:25"), "{err}");
    }
    refused(
        "extern \"C\" { i32 fn abs(i32 x); #[proof(trusted)] i32 fn labs(i32 x) req x > 1; }\n\
         i32 fn f() req true { unsafe { return abs(1); } } // NO: `abs` is not one\n\
         i32 fn g() req true { unsafe { return labs(1); } } // NO: `x > 1` holds for this call of `labs`",
    );
    refused("extern \"C\" i32 fn abs(i32 x) req x > 0; // NO: nobody can prove the contract of the C function `abs`");
    refused("#[proof(sure)] i32 fn f() { return 1; } // NO: `proof` knows only `trusted`");
}

/// A program for a chip: proven from its entry point, with the panic handler.
#[test]
fn proofs_in_a_no_std_program() {
    if !have_solver() || !have_clang() || !cfg!(all(target_os = "linux", target_arch = "x86_64")) || Command::new("ld.lld").arg("--version").output().is_err() {
        return;
    }
    let src = "#![noStd]\n#![noMain]\n\
        asm(\".globl _start\", \"_start:\", \"  call app_main\", \"  ud2\");\n\
        #[panicHandler]\n\
        void fn onPanic(PanicInfo info) { exit((u64)info.line); while (true) { } }\n\
        #[proof(trusted)]\n\
        void fn exit(u64 code) { unsafe { asm(\"syscall\", in(\"rax\") 60, in(\"rdi\") code); } }\n\
        static u32[3] DATA = [10, 20, 30];\n\
        u32 fn at(u32[] a, usize i) req i < a.len { return a[i]; }\n\
        u32 fn sum(u32[] a) req true { mut u32 s = 0; for (mut usize i = 0; i < a.len; i++) { s += at(a, i); } return s; }\n\
        void fn unsure(usize i) { at(DATA, i); }\n\
        #[unsafe(export)]\n\
        extern \"C\" void fn app_main() CONTRACT {\n\
            if (sum(DATA) != 60) { exit(1); }\n\
            LAST\n\
        }\n";
    let run = |contract: &str, last: &str| {
        let (dir, ok, err) = build(&src.replace("CONTRACT", contract).replace("LAST", last), &[]);
        assert!(ok, "{err}");
        Command::new(dir.join("main.elf")).status().unwrap().code()
    };
    assert_eq!(run("req true", "exit(77);"), Some(77));
    // Not proven: the check of `req` stops at the call in line 11.
    assert_eq!(run("", "unsure(3);"), Some(11));
}

/// Registers through pointers, a `static mut` buffer and a method of a trait.
#[test]
fn proves_code_for_chips() {
    proven(r#"
static mut u8[16] RING = [0; 16];
static mut usize HEAD = 0;
const usize SIZE = 16;
const u32 GPIO = 0x3FF44000;
trait Pin { void fn set(mut this, bool on); }
struct Led { u32 pin; }
impl Pin for Led { void fn set(mut this, bool on) { if (this.pin < 32) { writeReg(8, (u32)1 << this.pin); } } }
void fn writeReg(u32 off, u32 v) req true { unsafe { p := (*mut u32)(usize)(GPIO + off); p.writeVolatile(v); } }
u32 fn readReg(u32 off) req true { unsafe { p := (*const u32)(usize)(GPIO + off); return p.readVolatile(); } }
void fn put(u8 b) req true {
    unsafe { usize h = HEAD; if (h < SIZE) { RING[h] = b; } HEAD = (h + 1) % SIZE; }
}
void fn blink(mut Led l) req true { l.set(true); l.set(false); }
void fn main() { put(3); put(4); unsafe { println("{0}", RING[1]); } }
"#, "4\n");
}

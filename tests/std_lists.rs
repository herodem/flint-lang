//! Tests of `extend`, `extendFromSlice`, `drain` and of the wrapping, checked, saturating and overflowing arithmetic, and of `i128` / `u128`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Runs `flint run` on the program (`--interp`: in the interpreter) with the arguments after `--`.
/// Returns (success, stdout, stderr), without colors.
fn flint(src: &str, interp: bool, args: &[&str]) -> (bool, String, String) {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir: PathBuf = std::env::temp_dir().join(format!("flint_lists2_test_{}_{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("main.fl");
    std::fs::write(&path, src).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_flint"));
    c.arg("run").args(interp.then_some("--interp")).arg(&path).current_dir(&dir);
    if !args.is_empty() {
        c.arg("--").args(args);
    }
    let out = c.env("FLINT_TEST_SET", "from outside").env_remove("FLINT_TEST_UNSET").output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let strip = |b: &[u8]| {
        let s = String::from_utf8_lossy(b).replace("\r\n", "\n");
        let mut parts = s.split('\u{1b}');
        let mut out = parts.next().unwrap_or("").to_string();
        parts.for_each(|p| out.push_str(p.split_once('m').map_or("", |x| x.1)));
        out
    };
    (out.status.success(), strip(&out.stdout), strip(&out.stderr))
}

/// Runs the program in the interpreter and as a native program; both must print `expected`.
fn both(src: &str, expected: &str) {
    for interp in [true, false] {
        let (ok, out, err) = flint(src, interp, &[]);
        assert!(ok, "program failed (interpreter: {interp}):\n{err}");
        assert_eq!(out, expected, "interpreter: {interp}\n{err}");
        assert!(interp || !err.contains("runs in the interpreter") || err.contains("clang was not found"), "not native:\n{err}");
    }
}

#[test]
fn extend_and_drain() {
    both(
        r##"
use std::heap::{List, HashMap, HashSet};
struct D { i32 n; }
impl Drop for D { void fn drop(mut this) { print("~{0} ", this.n); } }
own D fn d(i32 n) { return D { n = n }; }
void fn main() {
    mut l := own List<i32>::of([1, 2, 3, 4, 5]);
    foreach (x in l.drain(0..<2)) { print("{0} ", x); }
    println("{0}", l);
    l.extendFromSlice([6, 7]);
    println("{0} {1}", l, l.capacity());
    l.extend(own (10..12).iter());
    l.extend(20..<23);
    l.extend(own List<i32>::of([30, 31]).intoIter().skip(1));
    m := own List<i32>::of([40, 41]);
    l.extend(own m);
    println("{0}", l);
    foreach (x in l.drain(1..)) { if (x == 6) { break; } }
    println("{0}", l);
    l.extend(0..5); l.drain(2..3); println("{0}", l);
    l.drain(..<2); println("{0}", l); 
    l.drain(..); println("{0}", l);
    mut b := own List<u8>::new(); b.extend(1..<4); println("{0}", b);
    mut q := own List<D>::new();
    foreach (i in 0..<6) { q.push(own d(i)); }
    foreach (x in q.drain(1..<5)) { println("got {0}", x.n); if (x.n == 2) { break; } }
    println("| {0} {1}", q.len(), q[1].n);
    mut z := own q.intoIter(); println("{0}", z.next().unwrap().n);
}
"##,
        r##"1 2 [3, 4, 5]
[3, 4, 5, 6, 7] 5
[3, 4, 5, 6, 7, 10, 11, 12, 20, 21, 22, 31, 40, 41]
[3]
[3, 0, 3, 4, 5]
[3, 4, 5]
[]
[1, 2, 3]
got 1
~1 got 2
~2 ~3 ~4 | 2 5
0
~0 ~5 "##,
    );
}

#[test]
fn extend_through_traits() {
    both(
        r##"
use std::heap::{List, HashMap, HashSet};
void fn addAll<C>(mut C c) where C : Extend<i32> { c.extend(1..3); c.extend(own List<i32>::of([9])); }
own List<I::Item> fn collect<I>(own I items) where I : IntoIterator { mut l := own List<I::Item>::new(); l.extend(own items.intoIter()); return l; }
struct Total { i32 sum; }
impl Extend<i32> for Total { void fn extend<I>(mut this, own I items) where I : IntoIterator<Item = i32> { foreach (x in own items.intoIter()) { this.sum += x; } } }
void fn main() {
    mut l := own List<i32>::new(); addAll(mut l); mut t := own Total { sum = 0 }; addAll(mut t); println("{0} {1}", l, t.sum);
    println("{0}", collect(own l));
    mut s := own String::from("a");
    s.extend(own List<char>::of(['b', 'ž']));
    s.extend(own List<string>::of(["-x", "-y"]));
    s.extend(own List<String>::of([own String::from("!")]));
    println("{0}", s);
    mut m := own HashMap<String, i32>::new();
    mut p := own List<(String, i32)>::new(); p.push(own (own String::from("k"), 1)); p.push(own (own String::from("m"), 2)); p.push(own (own String::from("k"), 3));
    m.extend(own p); println("{0}", m);
    mut h := own HashSet<i32>::new(); h.extend(1..4); h.extend(3..5); println("{0}", h);
    mut e := own List<i32>::new(); e.extend(0..<0); foreach (x in e.drain(..)) { println("{0}", x); } println("{0}", e.capacity());
}
"##,
        r##"[1, 2, 3, 9] 15
[1, 2, 3, 9]
abž-x-y!
{k: 3, m: 2}
{1, 2, 3, 4, 5}
0
"##,
    );
}

#[test]
fn integer_arithmetic_without_stopping() {
    both(
        r##"
u32 fn fnv(u8[] b) { mut u32 h = 2166136261; foreach (x in b) { h = (h ^ (u32)x).wrappingMul(16777619); } return h; }
T fn twice<T>(T x) where T : WrappingAdd { return x.wrappingAdd(x); }
void fn main() {
    i32 a = 2147483647; u8 b = 200; i64 c = -9223372036854775808; u64 d = 18446744073709551615; i8 e = -128;
    println("{0} {1} {2} {3}", a.wrappingAdd(1), a.checkedAdd(1), a.saturatingAdd(5), a.overflowingAdd(1));
    println("{0} {1} {2} {3}", b.wrappingAdd(100), b.checkedAdd(55), b.saturatingAdd(100), b.overflowingSub(201));
    println("{0} {1} {2} {3}", c.wrappingSub(1), c.checkedMul(-1), c.saturatingMul(-1), c.saturatingMul(2));
    println("{0} {1} {2} {3}", d.wrappingMul(d), d.checkedMul(2), d.saturatingMul(2), d.overflowingMul(1));
    println("{0} {1} {2} {3}", e.wrappingMul(-1), e.wrappingSub(1), e.saturatingAdd(-1), e.overflowingMul(-1));
    println("{0} {1}", fnv("hello".bytes()), twice((u8)200));
    println("{0}", (5).wrappingAdd(6));
    usize z = 0; println("{0} {1}", z.wrappingSub(1), z.checkedSub(1));
}
"##,
        r##"-2147483648 None 2147483647 (-2147483648, true)
44 Some(255) 255 (255, true)
9223372036854775807 None 9223372036854775807 -9223372036854775808
1 None 18446744073709551615 (18446744073709551615, false)
-128 127 -128 (-128, true)
1335831723 144
11
18446744073709551615 None
"##,
    );
}

#[test]
fn plus_still_stops_on_overflow() {
    for interp in [true, false] {
        let (ok, _, err) = flint("void fn main() { mut u8 a = 255; a += 1; println(\"{0}\", a); }", interp, &[]);
        assert!(!ok && err.contains("overflow"), "{err}");
    }
}

#[test]
fn numbers_of_128_bits() {
    both(
        r##"
u128 fn next(mut u128 s) { s = s.wrappingMul(47026247687942121848144207491837523525).wrappingAdd(0x5851F42D4C957F2D14057B7EF767814F); return s ^ (s >> 61); }
struct S { u8 a; i128 b; }
void fn main() {
    mut u128 s = 12345; mut u128 h = 0; mut i128 g = 0;
    foreach (i in 0..<400) {
        a := next(mut s) >> (i % 128); b := (next(mut s) >> ((i * 37) % 128)) | 1;
        if (a / b * b + a % b != a || a % b >= b) { panic("bad"); }
        h = h.wrappingMul(31).wrappingAdd(a / b).wrappingMul(31).wrappingAdd(a % b);
        i128 c = (i128)next(mut s) >> (i % 120); i128 d = ((i128)next(mut s) >> ((i * 53) % 127)) | 1;
        g = g.wrappingMul(31).wrappingAdd(c / d).wrappingMul(31).wrappingAdd(c % d);
        if (i % 40 == 0) {
            println("{0} {1} {2} {3}", a, b, c, d);
            println("{0} {1} {2} {3}", (f64)a, (f64)c, (f32)a, (f32)c);
            println("{0} {1} {2}", (u128)(f64)a, (i128)(f64)c, (i128)(f32)c);
            println("{0} {1} {2} {3}", c.checkedMul(d), c.overflowingSub(d), a > b, c < d);
        }
    }
    println("{0} {1}", h, g);
    i128 mx = 170141183460469231731687303715884105727; i128 mn = -mx - 1; u128 um = 340282366920938463463374607431768211455;
    println("{0} {1} {2}", mx, mn, um);
    println("{0:X} {1:x} {2:X} {3:D50} {4:N0} {5:F2} {6:E3} {7,45}|", um, mn, (i128)-5, mn, um, mx, um, mn);
    println("{0:X} {1:D5} {2:x} {3:N0} {4:X4} {5:P0} {6:E2}", (i8)-5, -42, (i64)-1, 1234567, 255, 3, -12345);
    println("{0} {1} {2} {3}", (f64)um, (f32)um, (f64)mn, (f32)mx);
    f64 big = f64::parse("1e39").unwrap(); f64 z = 0.0; println("{0} {1} {2} {3} {4} {5}", (u128)big, (i128)big, (i128)-big, (u128)-1.5, (i128)-1.5, (i128)(z / z));
    t := own S { a = 1, b = -5 }; println("{0} {1} {2}", t.b, (u128)t.a, !um);
    i128[3] q = [1, 2, 3]; mut i128 sum = 0; foreach (x in q) { sum += x; } println("{0} {1} {2}", sum, q, q == [1, 2, 3]);
    foreach (i in mx - 2..mx) { print("{0} ", i); } println("");
    foreach (i in um - 1..um) { print("{0} ", i); } foreach (i in mn..<mn + 2) { print("{0} ", i); } foreach (i in mn..<mn) { print("never"); } println("");
    mut l := own List<i128>::new(); foreach (i in 0..<9) { l.push(mn + (i128)i); } println("{0}", l);
    foreach (x in ["-170141183460469231731687303715884105728", "-170141183460469231731687303715884105729", "170141183460469231731687303715884105728", "340282366920938463463374607431768211455", "340282366920938463463374607431768211456", " +7 ", "x", "-0", "-99999999999999999999"]) { pi(x); }
    println("{0} {1} {2} {3}", 5 - (i128)7, um & 255, um >> 100, mn >> 100);
}
use std::heap::List;
void fn pi(string s) { match (i128::parse(s)) { Ok(v) => { println("{0}", v); } Err(e) => { println("{0}", e); } } match (u128::parse(s)) { Ok(v) => { println("{0}", v); } Err(e) => { println("{0}", e); } } }
"##,
        r##"134707332696001660108244832302106832357 335139886363287987678469351988854518413 -85205865502980109145982204034865079669 -141750058911606503790038726125608261633
134707332696001650000000000000000000000 -85205865502980100000000000000000000000 134707340000000000000000000000000000000 -85205870000000000000000000000000000000
134707332696001653428502886510382546944 -85205865502980100149495456660191182848 -85205865261086170681736168050394136576
None (56544193408626394644056522090743181964, false) false false
162654398751957625482682724 8398639754474275 123127285497082731539193212 283629747895
162654398751957630000000000 123127285497082730000000000 162654400000000000000000000 123127285000000000000000000
162654398751957630628921344 123127285497082733752483840 123127285102156350536810496
Some(34922560944533264904419336031255288740) (123127285497082447909445317, false) true false
120796803024921 3516338142046340858418711896654485 95120848844293 50401058848537046936401
120796803024921 95120848844293 120796800000000 95120850000000
120796803024921 95120848844293 95120850419712
Some(4794191500324008642414154157122809493) (-50401058753416198092108, false) false true
192 997805524407 -169978385817686950791482200163255148288 -67224497882651761257019705521137831
192 -169978385817686940000000000000000000000 192 -169978390000000000000000000000000000000
192 -169978385817686941582776555419010596864 -169978386699785521599029491103436898304
None (-169911161319804299030225180457734010457, false) false true
70897169174096695130324891775 60535319736225209884266422635 -108342625366722682710157769 396268711
70897169174096690000000000000 -108342625366722680000000000 70897170000000000000000000000 -108342630000000000000000000
70897169174096692133559795712 -108342625366722677292662784 -108342625555447766526722048
Some(-42932792500427099772016205728265759) (-108342625366722683106426480, false) true true
58435344729908449 16548731 -53499573298272 124539347010902021047
58435344729908450 -53499573298272 58435345000000000 -53499572000000
58435344729908448 -53499573298272 -53499572256768
Some(-6662801923928684582487280552730784) (-124539400510475319319, false) true true
35782 123254884137540690013145 -83035962611329746302401402504766713858 -95511370976755498468555673774459
35782 -83035962611329750000000000000000000000 35782 -83035960000000000000000000000000000000
35782 -83035962611329750970211427295923535872 -83035961810844298547265383345185357824
None (-83035867099958769546902933949092939399, false) false true
6766148683008948846786723462104 11 131495623662982481566983536 87273
6766148683008949000000000000000 131495623662982480000000000 6766148700000000000000000000000 131495620000000000000000000
6766148683008949107632822550528 131495623662982476721029120 131495622881078578063081472
Some(11476017563939470113795354137328) (131495623662982481566896263, false) true false
12412057709950581840 1867720589902198577 132366425336768 93987039088331201
12412057709950583000 132366425336768 12412058000000000000 132366430000000
12412057709950582784 132366425336768 132366429323264
Some(12440728392109487472025546898368) (-93854672662994433, false) true true
1042774 18392268694535923607795756669037993 164324736382508194294275819000597115236 33860606448627925755846199079
1042774 164324736382508200000000000000000000000 1042774 164324740000000000000000000000000000000
1042774 164324736382508195186668996690840649728 164324736011201231249200678622839439360
None (164324736348647587845647893244750916157, false) false false
294112488245136955562292815156947484675 120490116810080396858723393001561971270
170141183460469231731687303715884105727 -170141183460469231731687303715884105728 340282366920938463463374607431768211455
FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF 80000000000000000000000000000000 FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFB -00000000000170141183460469231731687303715884105728 340,282,366,920,938,463,463,374,607,431,768,211,455 170141183460469231731687303715884105727.00 3.403E+038      -170141183460469231731687303715884105728|
FB -00042 ffffffffffffffff 1,234,567 00FF 300 % -1.23E+004
340282366920938500000000000000000000000 inf -170141183460469230000000000000000000000 170141180000000000000000000000000000000
340282366920938463463374607431768211455 170141183460469231731687303715884105727 -170141183460469231731687303715884105728 0 -1 0
-5 1 0
6 [1, 2, 3] true
170141183460469231731687303715884105725 170141183460469231731687303715884105726 170141183460469231731687303715884105727 
340282366920938463463374607431768211454 340282366920938463463374607431768211455 -170141183460469231731687303715884105728 -170141183460469231731687303715884105727 
[-170141183460469231731687303715884105728, -170141183460469231731687303715884105727, -170141183460469231731687303715884105726, -170141183460469231731687303715884105725, -170141183460469231731687303715884105724, -170141183460469231731687303715884105723, -170141183460469231731687303715884105722, -170141183460469231731687303715884105721, -170141183460469231731687303715884105720]
-170141183460469231731687303715884105728
a negative number does not fit into u128
the number does not fit into i128
a negative number does not fit into u128
the number does not fit into i128
170141183460469231731687303715884105728
the number does not fit into i128
340282366920938463463374607431768211455
the number does not fit into i128
the number does not fit into u128
7
7
the text is not a valid i128
the text is not a valid u128
0
a negative number does not fit into u128
-99999999999999999999
a negative number does not fit into u128
-2 255 268435455 -134217728
"##,
    );
}

#[test]
fn arithmetic_of_128_bits_without_stopping() {
    both(
        r##"
T fn twice<T>(T x) where T : WrappingAdd { return x.wrappingAdd(x); }
void fn main() {
    i128 a = 170141183460469231731687303715884105727; i128 m = -170141183460469231731687303715884105728; u128 b = 340282366920938463463374607431768211455; u128 z = 0;
    println("{0} {1} {2} {3}", a.wrappingAdd(1), a.checkedAdd(1), a.saturatingAdd(5), a.overflowingAdd(1));
    println("{0} {1} {2} {3}", m.wrappingSub(1), m.checkedSub(1), m.saturatingSub(1), m.overflowingSub(1));
    println("{0} {1} {2} {3}", m.wrappingMul(-1), m.checkedMul(-1), m.saturatingMul(-1), m.saturatingMul(2));
    println("{0} {1} {2} {3}", b.wrappingMul(b), b.checkedMul(2), b.saturatingMul(2), b.overflowingMul(1));
    println("{0} {1} {2} {3}", z.wrappingSub(1), z.checkedSub(1), z.saturatingSub(1), b.saturatingAdd(1));
    println("{0} {1}", twice(b), a.checkedSub(-1));
}
"##,
        r##"-170141183460469231731687303715884105728 None 170141183460469231731687303715884105727 (-170141183460469231731687303715884105728, true)
170141183460469231731687303715884105727 None -170141183460469231731687303715884105728 (170141183460469231731687303715884105727, true)
-170141183460469231731687303715884105728 None 170141183460469231731687303715884105727 -170141183460469231731687303715884105728
1 None 340282366920938463463374607431768211455 (340282366920938463463374607431768211455, false)
340282366920938463463374607431768211455 None 0 340282366920938463463374607431768211455
340282366920938463463374607431768211454 None
"##,
    );
}

#[test]
fn arithmetic_in_constants() {
    both(
        r##"
const u32 PRIME = 16777619;
const u32 fn fnv(u8[5] b) { mut u32 h = 2166136261; mut usize i = 0; while (i < b.len) { h = (h ^ (u32)b[i]).wrappingMul(PRIME); i += 1; } return h; }
const u32 HELLO = fnv([104, 101, 108, 108, 111]);
const u8 TOP = ((u8)250).saturatingAdd(10);
static u8[3] T = [TOP.wrappingAdd(1), TOP.saturatingSub(5), TOP.checkedSub(5).unwrap()];
const (i32, bool) O = ((i32)2147483647).overflowingAdd(1);
const Option<i64> N = ((i64)9223372036854775807).checkedMul(2);
void fn main() { println("{0} {1} {2} {3} {4} {5}", HELLO, fnv([104, 101, 108, 108, 111]), TOP, T, O, N); }
"##,
        r##"1335831723 1335831723 255 [0, 250, 250] (-2147483648, true) None
"##,
    );
}

#[test]
fn numbers_of_128_bits_stop_on_overflow() {
    for (code, wanted) in [
        ("a += 1; println(\"{0}\", a);", "integer overflow: the result does not fit into u128"),
        ("println(\"{0}\", a * 2);", "integer overflow: the result does not fit into u128"),
        ("println(\"{0}\", a / (a - a));", "division by zero"),
        ("i128 m = -170141183460469231731687303715884105728; i128 k = -1; println(\"{0}\", m / k);", "integer overflow: the result does not fit into i128"),
    ] {
        let src = format!("void fn main() {{ mut u128 a = 340282366920938463463374607431768211455; {code} }}");
        for interp in [true, false] {
            let (ok, _, err) = flint(&src, interp, &[]);
            assert!(!ok && err.contains(wanted), "{err}");
            assert!(interp || !err.contains("runs in the interpreter") || err.contains("clang was not found"), "not native:\n{err}");
        }
    }
}

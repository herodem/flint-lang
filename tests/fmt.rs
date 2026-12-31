//! Tests of `flint fmt`. (That the look of `std` and `examples` is stable is tested in src/fmt.rs.)

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// `flint fmt -`: the exit code, stdout, stderr.
fn fmt(src: &str) -> (Option<i32>, String, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_flint")).args(["fmt", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    c.stdin.take().unwrap().write_all(src.as_bytes()).unwrap();
    let out = c.wait_with_output().unwrap();
    (out.status.code(), String::from_utf8(out.stdout).unwrap(), String::from_utf8_lossy(&out.stderr).to_string())
}

/// `src` is formatted to `want`, and `want` stays as it is.
#[track_caller]
fn becomes(src: &str, want: &str) {
    for src in [src, want] {
        let (code, out, err) = fmt(src);
        assert_eq!(code, Some(0), "{err}");
        assert_eq!(out, want);
    }
}

/// The statements of a function, already indented by 4.
#[track_caller]
fn body(src: &str, want: &str) {
    becomes(&format!("void fn f() {{\n{src}\n}}\n"), &format!("void fn f() {{\n{want}\n}}\n"));
}

/// A new folder with these files.
fn folder(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("flint_fmt_{}_{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (f, text) in files {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    dir
}

fn flint(dir: &Path, args: &[&str]) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_flint")).args(args).current_dir(dir).output().unwrap();
    (out.status.code(), String::from_utf8_lossy(&out.stdout).replace('\\', "/") + &String::from_utf8_lossy(&out.stderr))
}

#[test]
fn a_function() {
    becomes("i32 fn add(i32 a,i32 b){\nreturn a+b;}", "i32 fn add(i32 a, i32 b) {\n    return a + b;\n}\n");
    becomes("i32 fn add( i32 a , i32 b )\n{\n  return a+b ;\n\n}\n\n\n", "i32 fn add(i32 a, i32 b) {\n    return a + b;\n}\n");
    becomes("i32 fn one(){return 1;}", "i32 fn one() { return 1; }\n");
    becomes("", "");
}

#[test]
fn operators() {
    body("x:=-a+ - 1- -a*( b+c )%2;", "    x := -a + -1 - -a * (b + c) % 2;");
    body("y:=a<3&&b>(2)?1:2;", "    y := a < 3 && b > (2) ? 1 : 2;");
    body("a<<=1; b:=a<<2|a>>3;", "    a <<= 1;\n    b := a << 2 | a >> 3;");
    body("i ++; -- i; b:=! c&&~ d==0;", "    i++;\n    --i;\n    b := !c && ~d == 0;");
    body("s:=a[ 1 .. $-1 ]; t:=a[0 ..< n];", "    s := a[1..$ - 1];\n    t := a[0..<n];");
    body("p:=& raw const x; *const u8 q=(*const u8) p; *p=1;", "    p := &raw const x;\n    *const u8 q = (*const u8)p;\n    *p = 1;");
}

#[test]
fn casts_and_parentheses() {
    body("a:=(u8) x+(f64) -y; b:=(x) -1; c:=(N) * 2;", "    a := (u8)x + (f64)-y;\n    b := (x) - 1;\n    c := (N) * 2;");
}

#[test]
fn types() {
    becomes(
        "struct Q<T,usize N>where T:Copy{\nT[ N ] items;List< List<i32> > all;}",
        "struct Q<T, usize N> where T : Copy {\n    T[N] items;\n    List<List<i32>> all;\n}\n",
    );
    becomes("use std::heap::HashMap;\nown HashMap<K,V> fn make<K,V>(){ return HashMap<K,V>::new( ); }", "use std::heap::HashMap;\nown HashMap<K, V> fn make<K, V>() { return HashMap<K, V>::new(); }\n");
    becomes("&'a mut T fn get<T>(& 'a mut T x) { return x; }", "&'a mut T fn get<T>(&'a mut T x) { return x; }\n");
    becomes("enum E:u8{A=1,B=2}=A;\nenum F {\nCircle( f64 ),Rect{f64 w,f64 h},\n}", "enum E : u8 { A = 1, B = 2 } = A;\nenum F {\n    Circle(f64), Rect { f64 w, f64 h },\n}\n");
    becomes("use std::heap::{ List,String } ;", "use std::heap::{List, String};\n");
}

#[test]
fn where_and_contracts() {
    becomes("void fn f<T>(T x)\nwhere T:Copy {\ng();\n}", "void fn f<T>(T x)\n    where T : Copy\n{\n    g();\n}\n");
    becomes("i32 fn f(i32 x) req x>0\n{\nreturn x;\n}", "i32 fn f(i32 x) req x > 0 {\n    return x;\n}\n");
}

#[test]
fn blocks() {
    body("if(a){b();}\nelse{\nc();}", "    if (a) { b(); }\n    else {\n        c();\n    }");
    body("if(a){\nb();\n}\nelse if(c)\n{\nd(); }", "    if (a) {\n        b();\n    } else if (c) {\n        d();\n    }");
    body("while(a&&\nb)\n{ c();\n}", "    while (a &&\n        b) {\n        c();\n    }");
    body("do{\na();\n}\nwhile(b) ;", "    do {\n        a();\n    } while (b);");
    body("for(mut i:=0;i<3;i++){ }\nfor(;;){\n}", "    for (mut i := 0; i < 3; i++) { }\n    for (;;) { }");
    body("match(x){ A|B=>{ a(); } _=>{ } }", "    match (x) { A | B => { a(); } _ => { } }");
    body("t:=match(x){ A=>1,\nB=>2, };", "    t := match (x) {\n        A => 1,\n        B => 2,\n    };");
}

#[test]
fn statements_on_more_lines() {
    body("x:=foo(1,\n2)\n.bar( );", "    x := foo(1,\n        2)\n        .bar();");
    body("x:=foo(\n1,\n2\n);", "    x := foo(\n        1,\n        2\n    );");
    body("p:=own P{\nx=1,\ny=2 };", "    p := own P {\n        x = 1,\n        y = 2\n    };");
    body("each(list,void fn(i32 a)=>{\ng(a);\n},3);", "    each(list, void fn(i32 a) => {\n        g(a);\n    }, 3);");
}

#[test]
fn comments_and_blank_lines() {
    becomes(
        "// one\n\n\n//two\nvoid fn f(){ // three\n\n  // four\n  a(); /* five */\n\n\n  b(/* six */1);\n  // seven\n\n}\n// eight",
        "// one\n\n//two\nvoid fn f() { // three\n\n    // four\n    a(); /* five */\n\n    b(/* six */ 1);\n    // seven\n}\n// eight\n",
    );
    // (the other lines of a comment move with the first)
    body("  /* a\n     b */\n  g();", "    /* a\n       b */\n    g();");
}

#[test]
fn comments_in_a_column() {
    body("    a( 1 );      // one\n    bb(1,2);     // two\n    c();// three", "    a(1);        // one\n    bb(1, 2);    // two\n    c(); // three");
}

#[test]
fn line_ends_stay() {
    becomes("void fn f(){\r\na();\r\n}\r\n", "void fn f() {\r\n    a();\r\n}\r\n");
}

#[test]
fn quotes_and_attributes() {
    becomes(
        "#![noStd]\n#[derive( Debug,Clone )]\nstruct P {\n#[serde( default )] i32 x;\n}",
        "#![noStd]\n#[derive(Debug, Clone)]\nstruct P {\n    #[serde(default)] i32 x;\n}\n",
    );
}

#[test]
fn mistakes_leave_the_file() {
    for (src, message) in [("void fn f() {\n  a(;\n}\n", "error"), ("void fn f() {\n", "never closed"), ("void fn f() { )\n", "belongs to it"), ("void fn f() { \"a }\n", "invalid string")] {
        let (code, out, err) = fmt(src);
        assert_eq!((code, out.as_str()), (Some(1), ""), "{src}");
        assert!(err.to_lowercase().contains(message) && err.contains("was not formatted"), "{err}");
    }
}

#[test]
fn a_project() {
    let (ugly, nice) = ("void fn main(){\n}\n", "void fn main() { }\n");
    let dir = folder(
        "project",
        &[("flint.toml", "[project]\nmain = \"main.fl\"\n"), ("main.fl", ugly), ("parts/a.fl", "pub i32 fn a( ) { return 1; }\n"), ("ok.fl", nice), ("build/b.fl", ugly), ("other/flint.toml", ""), ("other/c.fl", ugly), ("bad.fl", "void fn (\n")],
    );
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
    let (code, out) = flint(&dir, &["fmt", "--check"]);
    assert_eq!(code, Some(1));
    assert!(out.contains("not formatted: main.fl") && out.contains("not formatted: parts/a.fl") && out.contains("2 of 4 file(s) would change"), "{out}");
    assert_eq!(read("main.fl"), ugly);
    let (code, out) = flint(&dir, &["fmt"]);
    assert_eq!(code, Some(1), "{out}");
    assert!(out.contains("`bad.fl` has mistakes"), "{out}");
    assert_eq!((read("main.fl").as_str(), read("parts/a.fl").as_str()), (nice, "pub i32 fn a() { return 1; }\n"));
    assert_eq!((read("build/b.fl").as_str(), read("other/c.fl").as_str(), read("bad.fl").as_str()), (ugly, ugly, "void fn (\n"));
    assert_eq!(flint(&dir, &["fmt", "--check", "main.fl", "parts"]).0, Some(0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn without_a_project() {
    let dir = folder("none", &[("a.fl", "void fn main(){ }\n")]);
    let (code, out) = flint(&dir, &["fmt"]);
    assert!(code == Some(2) && out.contains("name the files or folders"), "{out}");
    assert_eq!(flint(&dir, &["fmt", "."]).0, Some(0));
    assert_eq!(std::fs::read_to_string(dir.join("a.fl")).unwrap(), "void fn main() { }\n");
    let _ = std::fs::remove_dir_all(&dir);
}

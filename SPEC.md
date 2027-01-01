# Flint — Language Specification

**Version:** 0.2 (describes the current implementation)
**Czech version:** [SPEC.cs.md](SPEC.cs.md)

Items marked **[OPEN]** are not decided yet. Section 20 lists what is planned but not implemented.

---

## 1. Goals

Flint is a general-purpose, statically typed programming language that combines:

- **Memory safety without a garbage collector** – ownership, moves and borrowing are checked at compile time. No garbage collector, no null. Usable for GUI scripting as well as for operating systems and embedded devices.
- **Code that reads like C#, Java or Python** – type before the name, `{ }` blocks, `;` after statements, values are used directly (`&` and `*` only for kept borrows, §7.5, and for raw pointers in low-level code, section 15).
- **Memory rules that stay invisible until they are broken** – reading a value is never marked. Only the two things that matter are written, both at the definition and at the call: `mut` (the callee changes my value) and `own` (I give my value away). A broken rule gives an error message that says how to fix it.
- **Simplicity first** – lifetimes are inferred and written only where it would be ambiguous.

---

## 2. Programs and source files

- Encoding UTF-8, file extension `.fl`.
- A program may consist of several files (modules, section 17); the main file holds `main`.
- A file consists of `use` declarations and top-level declarations in any order: functions, structs, enums, `impl` blocks, type aliases and global variables (section 5.3). A declaration can be used before it appears in the file.
- The entry point is `main`, with no parameters. It returns `void`, `i32` or, like in Rust, any type with the trait `Termination`, above all a `Result`. Arguments of the program come from `std::env::args()`.
- Exit code of the program: `void fn main()` ends with **0**; `i32 fn main()` returns the exit code itself (0 = success, like C# `static int Main()`). Only the low 8 bits reach the operating system (0–255), so keep the value in that range. A compile or run-time error always ends with **1**.
- **`main` with a `Result`** may use `try` directly. `Ok()` ends with **0** (`Ok(n)` of a `Result<i32, E>` with `n`); `Err(e)` writes `Error: ` and the text of `e` to the standard error and ends with **1**. The error needs `Printable`.
- **`Termination`** (`std::core`) makes the exit code from the result of `main`: `trait Termination { i32 fn report(own this); }`. `void`, `i32` and `Result<T, E>` (`T` with `Termination`, `E` with `Printable`) have it from the standard library, written in plain Flint; a type of your own gets it with an `impl`. Differences from Rust: the error is written through `Printable` (Rust uses `Debug`), and `i32` may be returned directly.

```
void fn main() {
    println("Hello, Flint!");
}

i32 fn main() {          // alternative: the return value is the exit code
    println("Hello, Flint!");
    return 0;
}

own Result<void, Error> fn main() {    // alternative: `try` in `main` (Error of std::io)
    text := try fs::readToString("map.txt");
    println("{0}", text);
    return Ok();
}

enum Status { Good, Bad }
impl Termination for Status {
    i32 fn report(own this) { match (this) { Good => { return 0; } Bad => { return 3; } } }
}
Status fn main() { return Status::Bad; }    // alternative: a type of the program, exit code 3
```

---

## 3. Lexical structure

### 3.1 Comments

```
// line comment: up to the end of the line

/* block comment:
   may span several lines */

x := 6 /* also inside an expression */ / 3;
```

Block comments work as in C#:

- They **do not nest**: the first `*/` ends the comment. In `/* a /* b */ c */` the comment ends after `b`, and the final `*/` is an error.
- A `/*` that is never closed is an error that points at the `/*`.
- A `*/` outside a comment is an error (`*/` without a matching `/*`).
- Inside a string (`"/* text */"`) and inside a `//` comment, `/*` has no meaning.

### 3.2 Identifiers

Letters, digits and `_`, not starting with a digit. **Upper and lower case are different** (`count`, `Count` and `COUNT` are three names).

Names of built-in types (`i32`, `f64`, `bool`, `string`, ...) are reserved: they cannot name a variable, parameter, function, struct or alias. That is why `(f32)x` is always a cast (§12.1). Names of structs, enums, traits, type aliases and type parameters in scope cannot name a variable, parameter, global or function either. So `(Status)n` is a cast too (§9.4), and `Point { ... }` is always a struct value. `Option`, `Some` and `None` (§11.1) are reserved the same way, and so is the built-in function `panic` (§14.4).

### 3.3 Keywords

```
if else while do for break continue return mut own true false type fn struct copy impl this match try foreach in enum const static unsafe undefined trait where use pub as extern asm includeStr includeBytes
```

`union` is a keyword only at a declaration (`union Name`, §9.6), `req` and `ens` only after the header of a function (§8.5). `undefined` is reserved and has no meaning (§15.7).

### 3.4 Literals

| Kind | Examples |
|------|----------|
| Integer | `42`, `1_000_000`, `0xFF`, `0b1010`, `0o17` (octal) |
| Float | `3.14`, `1_000.5`, `2.5e-3`, `1e9` |
| Bool | `true`, `false` |
| Character | `'A'`, `'č'`, `'\n'`, `'\''`, `'\u{1F600}'` (type `char`) |
| Byte | `b'A'`, `b'\n'`, `b'\xFF'` (type `u8`) |
| String | `"hello"`, escapes `\n \t \r \0 \\ \" \'`, `\x41` (up to `\x7F`), `\u{263A}` |

A number literal has no fixed type; it takes the type its place requires (`u8 x = 200;`). Without a hint an integer is `i32` and a float is `f64`. The compiler checks that the value fits. An exponent makes a number a float, as in Rust: `1e9` is 1 times 10 to the 9th, `1e-3` is `0.001`; `i32 x = 1e9` is an error, write `(i32)1e9`. A float too big for its type (`1e400`, `f32 x = 1e39`) is an error too. **A variable declared from a bare integer literal takes its type from how it is used, like in Rust:** in `mut i := 0; while (i < a.len) { ... }` the variable `i` is `usize`, in `n := 5; u8 b = n;` `n` is `u8`; the first use that needs another integer type decides, otherwise it is `i32`. A byte literal is always a `u8` (`b'A'` is the number 65), like in Rust. A character literal holds exactly one Unicode scalar value; the escapes are the same as in strings (`\x` only up to `7F`, `\u{...}` up to `10FFFF`, not a surrogate); a byte literal takes an ASCII character or `\x00`–`\xFF`.

### 3.5 Operators and punctuation

```
+ - * / %   == != < > <= >=   && || !   ? :
= := += -= *= /= %=   ++ --
. ::   ( ) { } [ ] , ; =>   .. ..< $
```

`::` reaches everything that belongs to a **type** or a **module**: functions of a struct (`Point::origin()`, `List<u8, 16>::new()`), enum variants (`Color::Red`, `Shape::Circle(2.5)`, also in patterns), functions of enums (`Status::from(n)`, `Color::count()`), built-in functions of types (`i32::parse(s)`) and functions that an `impl` of a trait gives a built-in type (`string::format(...)`, `i32::default()`), functions of a type parameter (`E::count()`) and items of other modules (`use std::heapless::List;`, `physics::Body`, `m::sqrt(x)`, §17). `.` is only for **values**: fields and methods (`p.x`, `p.sum()`, `c.index()`) and tuple elements (`t.0`). The old forms `Point.origin()`, `Color.Red`, `i32.parse(s)`, `use std.math;` and `m.sqrt(x)` give an error with a hint to write `::`; `::` after a value (`p::sum()`) gives a hint to write `.`.

In front of a value, `&x` / `&mut x` makes a borrow and `*r` is the value behind it (§7.5); with raw pointers they take an address and read through it (section 15). Between two values, `&` is bitwise AND (§14.5). The old borrowing syntax (`r->x`, `@x`, `ref T`) is no longer valid; the compiler recognises it and explains the new form, and `&x` passed where a borrow is expected or `*x` on a non-pointer get a hint as well.

---

## 4. Types

### 4.1 Built-in types

| Type | Meaning |
|------|---------|
| `i8 i16 i32 i64 i128` | signed integers |
| `u8 u16 u32 u64 u128` | unsigned integers |
| `isize usize` | platform-sized integers (64-bit) |
| `f32 f64` | floating point numbers |
| `bool` | `true` / `false` |
| `char` | one Unicode character (a Unicode scalar value, 4 bytes), like Rust's `char`; copied like a number |
| `string` | UTF-8 text that is only read: a literal or borrowed text (like Rust's `str`, §4.5) |
| `void` | no value (only as a return type) |

There are no built-in aliases (no `int`, `double`) and **no implicit conversions**: `i32` and `i64` cannot be mixed. Numbers are converted explicitly with a cast, `(i64)x` (§12.1).

**`char`** is `Copy`, `Equatable`, `Comparable` (by its number: `'a' < 'b'`) and `Printable` (`println("{0}", c)` writes it as UTF-8, `c.toString()`). It is not a number: `(u32)c` gives its number (any integer type; a smaller one keeps the low bits, `(u8)'\u{1F600}'` is 0), and only a `u8` can become a `char`: `(char)b`, `(char)65` (a literal is then a `u8`), as in Rust. Other numbers are not always characters.

### 4.2 Other types

| Type | Example | Section |
|------|---------|---------|
| function type | `i32 fn(i32, mut i32)` | 8 |
| own text | `String`, `String<16>` | 4.5, 17.6, 17.7 |
| tuple | `(i32, string)` | 10 |
| result | `Result<i32, string>` | 11 |
| struct | `Point` | 9 |
| enum | `Color`, `Shape` | 9.4 |
| array, slice | `i32[3]`, `i32[2][3]`, `i32[]` | 4.4 |
| pointer | `*const i32`, `*mut u8` (data may be written through it); a variable `*mut u8 p` / `mut *mut u8 p` (the pointer may also change) | 15 |

Borrowing is **not part of a type**. Whether a variable owns its value or borrows it follows from how it was declared (sections 6 and 7). A return type says whether a function gives a new value (`own T`), a borrow (`T`) or a borrow for changing (`mut T`), section 7.6.

### 4.3 Type aliases

```
type Count = i32;
type Op = i32 fn(i32);
type Total = Count;      // an alias can refer to another alias
```

An alias is only another name; `Count` and `i32` are the same type. Aliases may be declared in any order. Redefining a built-in type, defining an alias twice and cycles (`A -> B -> A`) are errors.

### 4.4 Arrays and slices

An array has a **fixed length** that is part of its type. Its elements are stored inline (no heap). A list whose length changes up to a fixed capacity is `List<T, N>` of `std::heapless` (§17.6); a list that grows on the heap is `List<T>` of `std::heap` (§17.7).

```
i32[3] a = [1, 2, 3];        // values separated by commas: their count must match the type
b := [0; 100];               // `[value; count]`: i32[100], all zeros
i32[2][3] grid = [0; 2, 3];  // 2 rows of 3; the same as [[0; 3]; 2]
names := ["Jan", "Eva"];     // string[2]
i32[3] c;                    // no value yet: `c = [...]` later (§5.1); there are no default values
```

- Commas list the values; `[value; count]` repeats one value. The count must be known when compiling: a number, an integer constant or an expression with them, also with a call of a `const fn` (`[0; MAX * 2]`, `[0; seats(5)]`, §5.2; the same in the type, `i32[seats(5)]`), and the value must be a copy type: structs and strings are listed with commas.
- The type can be written (`i32[3] a = ...;`, like any typed declaration with `=`) or inferred (`a := [1, 2, 3];`). The type is found from all the values, so `[None, Some(3)]` is an array of `Option<i32>`. An empty array needs its type, from a declaration (`i32[0] e = [];`) or a parameter (`count([])`).
- **Indexes start at 0.** `a[i]` is checked at run time: an index outside the array stops the program with an error. A constant index that is out of range (`a[3]` on `i32[3]`) is a compile error. **An index is a `usize`, like in Rust**: no other integer type is converted on its own (`a[(usize)i]` for an `i32` that may be negative elsewhere, e.g. a coordinate); a literal or a variable from a literal fits.
- `a.len` is the number of elements (`usize`, like every length and index, as in Rust), a property without `( )` like the other facts of an array. It cannot be changed. (Until 2026-12 it was called `.length`; the old name gives an error with a hint.)
- **`$` inside `[ ]` is the index of the last element**: `a[$]` is the last element, `a[$ - 1]` the one before. In nested brackets `$` belongs to the innermost array. On any other type `$` means `x.len() - 1` and needs the trait `Len` (`usize fn len(this)`, std::core), so a user type with `Len` gets it too. `a[1..$]` runs to the end and is empty when `a` has one element or none: `..$` means `..<len`, so no `len - 1` is computed for an empty value. A computed `n - 1` below 0 stops the program (an overflow, like Rust); `n.checkedSub(1)` gives `None` instead and `n.saturatingSub(1)` gives 0 (traits `CheckedSub` / `SaturatingSub` of std::core, for every integer type; more in §14.4).
- Changing an element needs a changeable array: `mut a := ...; a[0] = 5; a[1] += 2; a[2]++;`.
- **Copying follows the element type**: an array of copy types (`i32[3]`, arrays of `copy struct`) is copied like a number (`b := a` is a copy); an array of move types (`string[2]`, plain structs) is borrowed or given away with `own`, like a struct. `own a[0]` is an error (an element cannot be taken out of an array); write `own a[0].copy()`.
- Arrays can be fields of structs (`i32[3] scores;`), returned from functions (`i32[3] fn make()`, `own string[2] fn names()`), compared with `==` / `!=` (element by element) and printed (`[1, 2, 3]`).

**Two dimensions.** `i32[2][3] m` is an array of 2 arrays of 3 (dimensions written in index order). `m[r][c]` is an element, `m.len` is 2, `m[0].len` is 3; the rows lie one after another in memory. A row `m[1]` can be passed where `i32[]` is expected.

**Slices.** A slice is a borrow of a contiguous part of an array; it has the type `T[]` (no length) and never owns anything.

```
s := a[1..3];            // elements 1, 2 and 3 (read only)
m := mut b[0..<2];       // elements 0 and 1, for changing: m[0] = 9 changes b
all := a[0..$];          // the whole array
i32 fn sum(i32[] s) { ... }           // takes an array of any length, a slice or a row
void fn clear(mut i32[] s) { ... }    // may change the elements: clear(mut b), clear(mut b[2..$])
```

- **Ranges**: `lo..hi` **includes** `hi`, `lo..<hi` stops before it; `a[2..]` (to the end), `a[..<2]`, `a[..2]` (from the start), `a[..]` (all). `a[2..1]` is empty. A range outside the array is a run-time error (a constant one a compile error).
- **Ranges are values (like Rust's `core::range`).** `a..b` anywhere (a variable, a return value, a field, an argument) is a copy struct of std::core, the compiler only writes the syntax as it: `a..<b` = `Range<T> { start, end }` (Rust's `a..b`), `a..b` = `RangeInclusive<T>` (Rust's `a..=b`), `a..` = `RangeFrom<T>`, `..<b` = `RangeTo<T>`, `..b` = `RangeToInclusive<T>`, `..` = `RangeFull`. `..` binds weaker than `||` (`r == (1..3)` needs the parentheses, like Rust). They have `contains(x)`, `isEmpty()`, `print` (`1..3`), `==`. **A range is not an iterator** (like Rust's new ranges, RFC 3550): it never changes, so it can be used again; `foreach (i in r)` asks it for a new iterator (`Iterable::iter()` → `RangeIter<T>` …, through the trait `Step` of the number types and `char`), and `r.next()` is an error – step by step with `mut it := own r.iter(); it.next();`. `foreach (i in 1..10)` written directly stays the plain counting loop; with other ends (`foreach (c in 'a'..'z')`) it goes through the range's iterator. Characters step like Rust: `'\u{D7FF}'` is followed by `'\u{E000}'` (the surrogates are no characters). Numbers in a range literal take their type from where it goes (`Range<usize> r = 2..<4;`, `s[1..3]`); like other number literals (§5), a variable with a range literal takes the type from its first use (`r := 2..<4; s[r]` makes it `Range<usize>`), and is `Range<i32>` when nothing says otherwise.
- Any type can be indexed with ranges: `impl Index<Range<usize>> for Row`, `impl Index<RangeInclusive<usize>> for Row` …; std::core does it for `string` (all six kinds).
- A slice follows the borrowing rules of section 7: while a slice is used, its array cannot be changed (a `mut` slice: not even read); two `mut` slices of one array cannot be used at the same time.
- A parameter `i32[] s` reads, `mut i32[] s` changes the caller's elements, the call is marked as usual: `sum(a)`, `clear(mut a)`. An array of copy elements is borrowed (not copied) when it is passed as a slice. A function may return a part of a parameter: `i32[] fn inner(i32[] s) { return s[1..$ - 1]; }`.
- **`&T[]` and `&mut T[]` are the same borrow written with `&`** (Rust's `&[T]` and `&mut [T]`, §7.5): `i32 fn sum(&i32[] s)` is called `sum(&a)`, `void fn clear(&mut i32[] s)` is called `clear(&mut b)` or `clear(&mut b[2..$])`.
- A borrow of a whole array `&T[N]` fits where a slice `T[]` is expected (Rust turns `&[T; N]` into `&[T]` too): `sum(r)`, `i32[] s = r;`, `return r;`, a field, `sum(&[1, 2, 3])`.
- **A `const` or a `static` may be a slice**: `const u8[] KEYS = [1, 2, 3];`. Like Rust's `const KEYS: &[u8] = &[1, 2, 3];`, the array is stored once in the program and the slice borrows it for the whole run (§5.3).
- `T[]` without `&` cannot be a struct field, a tuple element, a type argument, an `own` parameter or an `own` return type. Where a slice is to be stored, write `&T[]`: `struct Parser { &u8[] data; }`, `List<&i32[]>`, `Option<&mut i32[]>`. In 2D only the first dimension can be open: `i32[][3]` is a slice of rows of 3.
- Slices are compared with `==` / `!=` element by element, like in Rust, also with an array (`s == [1, 2, 3]`) and with a list (`list == s`, `s == list`, §17.7).
- A slice has `.len`, `s[i]` and can be sliced again; it cannot be copied with `.copy()` (its length is not known when compiling).

### 4.5 Text: `string` and `String`

Flint has two kinds of text, like Rust's `str` and `String`:

| Type | What it is | Memory |
|---|---|---|
| `string` | text you **only read**: a literal (`"hello"`), a `const`, or text lent to a function | literals are stored in the program; a `string` never allocates |
| `String` | **your own text** that can change and grow | on the heap (`std::heap::String`, §17.7) |
| `String<N>` | your own text of at most `N` bytes | inline, without the heap (`std::heapless`, §17.6) |

```
void fn greet(string name) { println("Hello, {0}!", name); }   // takes any text

greet("Eva");                                  // a literal
mut name := own String::from("Jan");           // own text on the heap
name += "ek";                                  // it grows
greet(name);                                   // a String is lent as `string`
t := own score.toString();                     // new text is always a `String`
string fn size(i32 n) { return n > 10 ? "big" : "small"; }   // a literal can be returned
```

- **Functions take `string`.** A read-only `string` parameter accepts a literal, a `string`, a `String` and a `String<N>`.
- **New text is a `String`**: `x.toString()`, `string::format(...)` and `a + b` on text give a new `String` (kept with `own`). `s += "!"` works on a `mut String` variable.
- A `string` cannot hold new text: `string t = n.toString();` is an error with a hint to declare `String`, and `s.copy()` of a `string` is an error (write `own String::from(s)`). A `String` is lent as `string` wherever a `string` is expected: a parameter, `string t = s;`, `t = p.name;`, `return p.name;` (deref coercion, below and §16.7); the borrow rules apply as for any borrow (`t` borrows `s`).
- **`string` is copied, like Rust's `&str`**: `b := a`, passing it and storing it never need `own` or `.copy()` (`own` on it is an error with a hint). A `copy struct` or a tuple may hold `string` fields. Copying a `string` copies only the view, not the text; the copy borrows the same text (§7.8).
- A function returning `string` may return a parameter (or a part of it) or a literal / `const` / `static` (it lives as long as the program).
- `==`, `!=`, `<`, `>` compare any two texts (`s == "abc"`); `print` and `string::format` show them.
- **Parts and bytes, like Rust:** `s.len()` is the length in **bytes** of UTF-8 (`"světe".len()` is 6). `s[a..b]`, `s[a..<b]` and `s[a..$]` give a part of the text (a `string` borrowing the same text); `s[i]` gives the byte as `u8`. Indexes count bytes. A part that starts or ends inside a character (`"světe"[0..2]` cuts `ě` in half) stops the program with *"byte 3 is inside a character"*, an index outside the text with *"out of bounds"*. None of this is built into the compiler: std::core writes `impl Len for string`, `impl Index<Range<usize>> for string` (and the other ranges) and `impl Index<usize> for string` as ordinary code; `s[a..b]` is `s[RangeInclusive { start = a, end = b }]`, `s[a..$]` is `s[Range { start = a, end = s.len() }]`. The error points into std/core.fl (Flint has no `#[track_caller]` yet).
- **Methods of text** (like Rust's `str`), written in std as `impl string` (they work on `String` and `String<N>` too, through `Deref`): `string::fromUtf8(bytes)` (the opposite of `bytes()`: `Result<string, Utf8Error>`, borrows the bytes, like `str::from_utf8`), `isEmpty()`, `bytes()` (`u8[]`), `isCharBoundary(i)`, `get(1..3)`, `get(2..)` … (trait `TextGet<R>`, one impl per kind of range; `Option<string>`: `None` outside the text or inside a character, no panic), `find(p)` (`Option<usize>`, a byte index), `contains(p)`, `startsWith(p)`, `endsWith(p)`, `trim()`, `trimStart()`, `trimEnd()` (Unicode white space, like Rust), `splitAt(i)` (`(string, string)`, panics inside a character). `toAsciiUppercase()` / `toAsciiLowercase()` (in std::heap) give a new `String` (only ASCII letters change, like Rust's `to_ascii_uppercase`). Characters (`impl char`): `isWhitespace()`, `isAsciiDigit()`, `isAsciiAlphabetic()`, `isAsciiUppercase()`, `isAsciiLowercase()`, `toAsciiUppercase()`, `toAsciiLowercase()`, `lenUtf8()`. `split()` and `chars()` come with iterators.
- `String` is **in the prelude** (§17.2, no `use` needed), except with `--no-heap`; a file that declares or imports its own `String` (e.g. `use std::heapless::String;`) uses that one. Messages call it just `String`.
- **Without the heap** (`--no-heap`) `toString()`, `string::format` and `+` on text are errors (they need the heap); print values directly with `println("{0} and {1}", a, b)` or use `String<N>`. A `const`/`static` value cannot make new text either (there is no heap while compiling); it can hold a literal: `const string NAME = "Flint";`.

---

## 5. Variables

```
x := 5;            // immutable, type inferred
i32 y = 7;         // immutable, explicit type
mut z := 0;        // mutable
mut u8 w = 200;    // mutable, explicit type
z = z + 1;         // assignment (only to `mut` variables)
i32 a := 5;        // ERROR: an explicit type cannot be combined with `:=`
i32 later;         // no value yet: gets it later, exactly once (§5.1)
const usize N = 4;   // known when compiling, can be an array length (§5.2)
```

- Variables are **immutable by default**; `mut` makes them mutable.
- Whether a variable owns its value or borrows it depends on the right side (section 7.1): `v := list` borrows, `v := "text"` owns. With an explicit type it is the same: `string s = name;` borrows `name`.
- `:=` declares with an inferred type, `Type name = value;` with an explicit type, `name = value;` assigns.
- **Shadowing is not allowed:** a name cannot be declared again while it is visible. **[OPEN]**
- A variable cannot have the name of a function or of a global variable.

### 5.1 Variables that get their value later

Like in Rust, a variable with an explicit type may be declared **without a value**. The compiler checks every path through the function:

```
string title;                  // no value yet
if (big) {
    title = "Big";
} else {
    title = "Small";
}
println("{0}", title);                  // fine: set on every path

i32 x;
x = 1;
x = 2;                         // error: `x` already has a value (it is not `mut`)

mut i32 total;                 // with `mut` it can be set again
total = 0;
total += 5;
```

- Reading the variable (also `x.field`, `x[i]`, `x++`, borrowing it) before it has a value is a compile error: "`x` is used before it gets a value". When it gets a value only on some paths (an `if` without `else`, inside a loop), the error says it **may** be used before it gets a value.
- A variable **without `mut`** gets its value **exactly once**. A second `=`, or an `=` that may run a second time (after an `if` that may have set it, or inside a loop), is a compile error. `loop { x = 1; break; }`-like code (`while (true) { x = 1; break; }`) is fine because the assignment runs once.
- With `mut` the variable can be set again, but it still must have a value before it is read.
- There are no default values: Flint never fills a variable with zeros. An array declared without a value (`i32[3] a;`) gets all its elements at once: `a = [1, 2, 3];` (`a[0] = 1;` before that is an error).

### 5.2 Constants: `const` and `const fn`

A **`const`** is a value known when the program is compiled. It can be declared at the top level of a file (a global) or inside a function, and it can be used as an array length or a count:

```
const i32 SIZE = 4;
const i32 fn square(i32 x) { return x * x; }

void fn main() {
    const i32 HALF = SIZE / 2;
    i32[HALF] a = [0; HALF];
    const i32 AREA = square(SIZE);
}
```

- **Each use of a `const` is a new value**, like a literal written there (Rust's `const`): `h := own H { s = NAME }`, `mut s := NAME;` owns its text; `own NAME` is not needed. A `const` has no address of its own (`&NAME` borrows a new value, §7.5) and never changes.
- **A compile-time value** may use literals, operators, casts, arrays, tuples, structs, enum values, other `const`s and `static`s (in any order, but not in a cycle) and calls of **`const fn`** functions and of built-in functions (`T::parse`, `copy`, ...; not `toString`, `string::format` or `+` on text, which need the heap, §4.5). A variable, a `static mut`, `print`, a lambda, a function value or `try` there is a compile error.
- **Array lengths and counts** can be any whole-number value known when compiling, like in Rust, in a value and in a type: a number, a `const`, an expression (`[0; MAX * 2]`, `i32[MAX * 2]`), a call of a `const fn` (`[0; seats(5)]`, `i32[seats(5)]`, `u8[mem::sizeOf<Header>()]`), and a `const` made from any of these:

```
const i32 fn seats(i32 rows) { return rows * 6; }
const i32 TOTAL = seats(5);

i32[TOTAL] all = [0; TOTAL];          // 30
i32[seats(2)] front = [0; seats(2)];  // 12, the same type as i32[12]
struct Bus { bool[seats(8)] taken; }
```

  The length is computed while the types are checked. Two types with the same length are the same type, however the length is written. A length that is negative, does not fit, or fails while it is computed (`panic`, division by zero) is a compile error at that place; so is a length that needs itself (`const usize A = [0; A].len;`: *"the length of this array depends on itself"*). A variable, or a `static` named directly, is an error that suggests `const`. **A type parameter can only stand alone as a length** (`T[N]`, `[v; N]`), as in Rust: `[0; N * 2]`, `i32[N + 1]` and `u8[mem::sizeOf<T>()]` are errors.
- **`const fn`** (`const i32 fn f(...)`, also methods `const i32 fn sum(this)`, `pub const ...`) is a function that may run while compiling. Its body may only call other `const fn` functions and built-in functions, and it may not print, use a `static mut` (read or write), call a function value, or call trait methods of a type parameter other than the built-in `compare` / `equals` / `toString`. It may use loops, local variables (also `mut`), `const`s, `static`s and `panic`. A `const fn` can also be called normally while the program runs. The functions of `std::math` are `const fn`.
- **The values are computed when the program is compiled**, like in Rust: a value that does not fit its type, a division by zero, an index out of bounds or a `panic` in the value of a `const` or `static` is a compile error that shows the place (*"the value of `A` cannot be computed: division by zero"*). In a function without type parameters this holds for its local `const`s too.

- **`const` parameters** (`void fn say<Args...>(const string fmt, Args... args)`): the argument must be known when compiling – a literal, a `const` or a `const` parameter of the function around (`f(fmt)` passes it on). The type is a number, `bool`, `char` or `string`; such a parameter is read (not `mut`/`own`). At run time it is an ordinary parameter.
- **`const { ... }` blocks** (Rust's inline `const`) run when the program is compiled, once for every call with the values of the `const` parameters and the number of values of a pack (`args.len`, §16.9), also through calls that pass them on (`inner(fmt, args...)`). They may use `const` values, `const` parameters, `args.len` and call `const fn` functions; a value of the running program, `return`, `break` or `continue` (out of the block) is an error. A `panic` (or another runtime error) inside is a **compile error at the call** (`a check of `say` that runs when compiling fails: ...`) with a note where it failed. In the running program the block does nothing. The text intrinsics `textLen` and `textByte` (§17) are `const`, so a `const fn` can read text (e.g. check a format text):

```
const usize fn holes(string s) {
    mut usize n = 0;
    mut usize i = 0;
    unsafe {
        while (i < textLen(s)) {
            if (textByte(s, i) == b'{') { n++; }
            i++;
        }
    }
    return n;
}
void fn say<Args...>(const string fmt, Args... args) where Args : Printable {
    const { if (holes(fmt) != args.len) { panic("the text has another number of {} than values"); } }
    ...
}
say("{} {}", 1, 2);      // fine
say("{}", 1, 2);         // compile error at this call
```

### 5.3 Global variables: `const` and `static`

A variable declared outside of functions is **global**: every function (and lambda) can use it. Like in Rust, a global is always declared with **`const`** or **`static`**, and its value is always known when the program is compiled. `:=` is not allowed outside of functions.

```
const i32 SIZE = 4;                        // put in at every use; can be an array length
static i32[SIZE] PRIMES = [2, 3, 5, 7];    // stored once
static string GREETING = "Hello";
static i32 AREA = square(SIZE);            // `square` must be a `const fn`
static mut u32 counter = 0;                // any function can change it, only in `unsafe { }`
static mut u8[1024] buffer = [0; 1024];

void fn tick() {
    unsafe { counter++; }                  // reading or changing a `static mut` needs `unsafe`
}
```

| Form | Can change | Stored |
|---|---|---|
| `const T NAME = v;` | no | put in at every use (like a literal) |
| `static T NAME = v;` | no | once; every use reads it (a move type is lent) |
| `static mut T name = v;` | yes, from any function, only inside `unsafe { }` | once |

- **`static` versus `const`:** a `static` exists once and every use reads (borrows) it, so it cannot be stored or given away without `.copy()`: `h := own H { s = NAME.copy() }`. In a native compiler a `static` is "one copy in memory, used by reference" (it has one address), a `const` is "copied into the code at every use".
- The value of a global (also the start value of a `static mut`) follows the rules for compile-time values (§5.2). A value computed while the program runs (reading a file, asking the user) belongs in a variable in `main` that is passed on. **[OPEN]** a once-initialised global like Rust's `OnceLock` may come later in the standard library.
- The old forms are errors with a hint: a global without `const`/`static` (`i32 X = 1;`, `mut i32 x = 0;`), `inline` (now `const`) and `readonly` (removed).
- **Globals always own their values.** `own NAME` and storing a move-type `static` somewhere (`take(own W)`, `H { s = W }`, `return W` from a function returning a borrow) are errors: use `NAME.copy()`. `g = value;` on a `static mut` needs an owned value, like a struct field. A local variable or a parameter cannot have the name of a global, a global not the name of a function or a type.
- **`static mut` needs `unsafe`** (like Rust): reading or changing a `static mut` outside `unsafe { }` is a compile error that suggests `unsafe`. Only its address (`&raw mut st`) may be taken anywhere. Any function and any thread can change it at any time, so the programmer marks the places where they have checked that this is fine. Safe shared state for threads (atomics, a mutex, a value set once) is in `std::sync` (§17.8). `static` and `const` without `mut` never change and need no `unsafe`; because every thread sees a `static`, its type must have the trait `Sync` (§16.7).
- **A `static mut` is never borrowed** (like Rust 2024): `s := buf[0..2]`, `m := mut buf`, `f(mut buf)`, `foreach (mut x in buf)`, `w := W` (a move type), and methods (`cur.grow()`, `cur.get()`) are compile errors. Inside `unsafe` its value is read and written directly – `counter++`, `buf[i] = 1`, `x := buf[i]`, `st.x = 5`, `st = S { ... }`, `snap := buf` (a copy of a copy type), `println("{0}", buf)` – or through a pointer: `p := &raw mut st; (*p).grow();`. `&st` and `&mut st` (also `&buf[i]`, `&st.x`) are errors inside `unsafe` too: write `&raw const` / `&raw mut` (§15.8). Because nothing can hold a borrow of it, a `static mut` can never change under a borrow.
- **A global slice** (`const T[] A = ...;`, `static T[] A = ...;`) borrows an array that lives as long as the program: an array written there (stored once), another global array or slice, a part of a `static` (`S[0..1]`), or `includeBytes`. A function may return it as `&'static T[] fn`. The array has an address also when the slice is a `const` (`&A[0]`, `*const T p = &A[0];`), because only the slice itself is put in at every use; the same holds behind a `const &T`. What a function call gives cannot be borrowed when it is itself a slice, and a `static mut` cannot be a slice (yet).
- **A borrow `&T` as a global** works as in Rust: `const &i32[3] A = &[1, 2, 3];` stores the value once for the whole program (also a value from a `const fn`: `&make()`), `const &Config C = &DEFAULTS;` borrows another `static`. `&NAME` of a `static mut` and `&mut` are errors here.
- Not yet: `static` inside functions, returning a borrow of a global from a function, a lambda as the value of a global.

### 5.4 Files in the program: `includeStr`, `includeBytes`

```
const string MAP = includeStr("map.txt");
const u8[] LOGO = includeBytes("logo.png");
```

The compiler reads the file and stores its content in the program (Rust's `include_str!` and `include_bytes!`); the finished program does not need the file.

- `includeStr("file")` is a `string`, the same as the content written in quotes, so it can stand wherever a text literal can: a format text (`print(includeStr("help.txt"))`), `asm(...)`. The file must be UTF-8. Nothing in it is changed (line ends, a byte order mark).
- `includeBytes("file")` is a `&u8[N]`: a borrow of an array with the length of the file in its type, which lives as long as the program (Rust's `&'static [u8; N]`). Its bytes cannot be changed. As every such borrow it fits where a slice `u8[]` is expected, so the length need not be written: `const u8[] LOGO = includeBytes("logo.png");`. With a length the compiler also checks the size of the file: `const &u8[1024] FONT = includeBytes("font.bin");`.
- Both can be used in functions too: `help := includeStr("help.txt");`. Every use reads the file again while compiling, so a file used in several places belongs in a `const`.
- **The path starts at the folder of the source file** that contains it, as in Rust; `/` works on every system.
- The path must be **a text literal**: a variable or a `const` is an error, because the file is read before anything has a value.
- A file that is missing or cannot be read is a compile error. A changed file is compiled in again by the next `flint build` / `flint run`.
- They are words of the language (like `asm`), not functions of `std`: every program and library uses them the same way, and nothing else can have these names.

### 5.5 What the program is compiled for: `cfg(...)`

```
const string SEP = cfg(targetOs = "windows") ? "\\" : "/";

if (cfg(all(unix, not(targetOs = "macos")))) { ... }
```

`cfg(...)` is a `bool` known while compiling (Rust's `cfg!(...)`, without the `!` like `includeStr`). It can stand wherever `true` can, also in the value of a `const`, in a `const fn` and in `const { }`.

- Conditions: `targetOs = "linux"`, `targetFamily = "unix"`, `targetArch = "x86_64"`, `targetPointerWidth = "64"`, the short `windows` and `unix`, `test` (the program with its tests, §18.6), `true` and `false`, and `all(...)`, `any(...)`, `not(...)`. The values are the same words as in Rust; a chip without a system has `targetOs = "none"`.
- **It answers for the target of the build**, not for the computer that compiles: `flint build --target ...` or `[target]` in `flint.toml` (§18.4), which `flint check` uses too. `flint run` and the interpreter are for this computer.
- As in Rust, both ways of `cfg(windows) ? a : b` are checked and compiled, so both must be right on every system. To leave out a part of the program, use the attribute `#[cfg(...)]` (§5.6).
- A value that no system has (`targetOs = "Windows"`) is a warning, like in Rust. An unknown condition (`target_os`) is an error; Rust only warns there, because its programs can add conditions of their own.
- Only `cfg(` is taken: `cfg` can be the name of a variable or a field, but not of a function.

### 5.6 Leaving out a part of the program: `#[cfg(...)]`

```
#[cfg(windows)]
use c "windows.h";

#[cfg(windows)]
i32 fn openFile(string path) { ... }

#[cfg(unix)]
i32 fn openFile(string path) { ... }

#[cfg(test)]
use std::heap::HashMap;   // only the tests need it
```

`#[cfg(condition)]` before a part of a program, as in Rust: when the condition does not hold, the program is read as if the part was not there. The conditions are those of §5.5.

- **Where it can stand**: before a declaration (also `use`, `type`, a whole `impl`, `extern "C" { }`), a member of an `impl` or a trait, a statement or a block in a function, a field of a struct, a variant of an enum, an arm of a `match`, a parameter, a type parameter (`fn f<T, #[cfg(unix)] U>`), an argument, a field in `Point { ... }` and an element of an array or a tuple. Nowhere else: not before a single value (`x := #[cfg(unix)] 5;`), before `else` or inside the `{ }` of a `use`.
- **Several of them** before one part must all hold. The order with other attributes does not matter.
- `#![cfg(windows)]` at the start of a file is for the whole file; when it does not hold, the file is empty.
- **What is left out is still read, but not checked**: the syntax must be right, but nothing in it is looked up. No file of a `use` is loaded, `includeStr` reads nothing, `compileError("...");` says nothing, and unknown types, attributes and conditions in it are no mistake.
- Generators (`#[derive(...)]`) get a struct without the fields that are left out, and may write `#[cfg(...)]` into their code.
- **`#[cfg(test)]`** is for what only tests need: it is not in `flint run` and `flint build`. When a program asks for `test` anywhere, `flint check` and the editor check it twice, with its tests and without them, like `cargo check --all-targets`.
- Editors see the code that is left out too: Go to Definition and completion work in it as if its condition held, and Find All References and renaming also find the uses in it. A name in code that cannot be compiled under any target here (`#[cfg(false)]`, a missing C header) is only offered to be renamed.
- Not there yet: `cfgAttr` (Rust's `cfg_attr`, an attribute with a condition) and conditions of one's own.

---

## 6. Ownership

### 6.1 Copy types and move types

Every value has exactly one owner. When the owner goes out of scope, the value is freed.

| Kind | Types | `b := a;` | `b := own a;` |
|------|-------|-----------|---------------|
| copy | numbers, `bool`, function types, `copy struct` | copy, `a` stays valid | error – `own` is not needed |
| move | `string`, `struct` (without `copy`) | `b` **borrows** `a` (section 7) | move, `a` is no longer valid |

A new value (a literal, the result of an expression, a struct literal, the result of an `own` function) always belongs to the variable it is stored in. A call of a function that gives a new value is marked `own` (7.6), and so is a literal of a move type that gets an owner:

```
name := "Flint";          // name owns the text
total := add(1, 2);       // a number: always a copy
hero := own create("Jan"); // a new value from an `own` function
p := Point { x = 1, y = 2 };                   // `copy struct`: no `own`
jan := own Player { name = own String::from("Jan"), score = 0 };   // a move type: `own`
```

**`own` before literals.** A struct literal, an array literal, a tuple literal or an enum value with data (including `Some(...)`, `Ok(...)`, `Err(...)`) of a **move type** is marked `own` where it gets an owner, so every transfer of ownership is visible and the reader also sees what kind of type it is:

| Where | Example |
|-------|---------|
| a new variable | `p := own Player { ... };`, `Player p = own Player { ... };` |
| assignment | `p = own Player { ... };`, `team.leader = own Player { ... };` |
| an `own` parameter | `team.add(own Player { ... });` |

- `own` goes only before the **outermost** literal; the literals inside it are part of it and are not marked: `t := own Team { leader = Player { ... } };`, `players := own [Player { ... }, Player { ... }];`, `pair := own (Player { ... }, 5);`, `x := own Some(Player { ... });`.
- No `own`: for copy types (`pt := Point { x = 1, y = 2 };` – `own` there is an error), for a temporary that gets no owner (`(Player { ... }).print();`, a read-only parameter `show(Player { ... })`), after `return` (the function already says `own`), and for variants without data (`Option<Player> o = None;`).
- A type parameter `T` without the `Copy` constraint counts as a move type (`own [a, b]` of `T` values).
- Calls of `own` functions keep their `own` everywhere, also inside literals: `Player { name = own String::from("Jan") }`.
- A missing or extra `own` is a compile error whose hint shows the fixed code.

### 6.2 Giving a value away with `own`

A move is always visible: it is written with `own`, at the definition of the function and at the call.

```
void fn consume(own string s) { ... }

name := "Flint";
consume(own name);     // name is given away
println("{0}", name);           // ERROR: `name` was given away and cannot be used any more
```

- `own x` gives the value of `x` away: to an `own` parameter, to a variable (`b := own a;`), or into a field (`Person { name = own n }`). `own` also marks the call of a function that gives a new value: `own create(...)`, `own b.copy()`.
- `return x;` gives a local owner away implicitly (it ends anyway), and `return this.value;` a field of one; the other fields are cleaned up.
- Only an owner can give its value away. A borrow cannot: use `own x.copy()` to get an independent copy.
- A moved `mut` variable can be assigned a new value and used again.
- A move in one branch of `if`, or in a loop, makes the variable "maybe moved" afterwards; using it is an error.
- `x.copy()` makes an owned copy of a value (a struct, a `String`, a list, ...), so `consume(own name.copy())` keeps `name`. A `string` is only read and is not copied (`own String::from(s)` makes own text). `copy` is an `own` function, so its call is marked `own` too.

---

## 7. Borrowing

### 7.1 Overview

Borrowing lets code use a value without owning it. Nothing special is written for reading; only changing (`mut`) and giving away (`own`) are marked:

| Parameter | Call | Meaning |
|-----------|------|---------|
| `T x` | `f(a)` | **read** – a shared borrow (copy types are simply copied) |
| `mut T x` | `f(mut a)` | **change** – a mutable borrow, changes reach the caller |
| `own T x` | `f(own a)` | **take over** – ownership moves to the function |

| Local variable | Meaning |
|----------------|---------|
| `v := a;` | `v` borrows `a` for reading (`a` of a simple type is copied) |
| `v := mut a;` | `v` borrows `a` for changing (`a` must be `mut`; not for simple types) |
| `v := own a;` | `a` is moved into `v` |
| `v := "text";`, `v := make();` | a new value, `v` owns it |

The keyword on the call must match the definition. A missing or extra keyword is a compile error with a hint:

```
void fn show(string s) { println("{0}", s); }
void fn increment(mut i32 x) { x = x + 1; }

show(name);              // OK
increment(mut counter);  // OK
increment(counter);      // ERROR: `increment` changes this argument, so it must be marked `mut`
show(mut name);          // ERROR: `show` only reads this argument; `mut` is not needed
```

A lambda or the name of a function written directly as an argument is a new value and needs no keyword (§8.4).

### 7.2 Using borrowed values

A borrowed value is used exactly like an owned one: `println("{0}", s)`, `s + "!"`, `p.x`, `p.sum()`. There is no dereference operator and no `->`.

Inside a function:

- a read parameter (`T x`) cannot be changed or assigned;
- a `mut` parameter is the caller's value under a new name: `x = x + 1;`, `x++`, `p.x = 5;` and `p.shift(1)` all change the caller's variable;
- an `own` parameter is the function's own value and can be changed freely.

### 7.3 `mut` on the left and on the right

`mut` on the **left** says the variable itself can be changed (an owner can get a new value, a borrow can be pointed elsewhere). `mut` on the **right** says the borrow can change its target. Both combinations are allowed:

```
v := a;              // read borrow, always of a
v := mut a;          // can change a, always borrows a
mut v := a;          // read borrow, can later borrow something else
mut v := mut a;      // can change a, and can later borrow something else
```

### 7.4 `=` changes only the variable itself

`=` always changes what the variable itself holds; **the value it borrowed before is never overwritten**. The right side is written exactly as in a declaration (7.1), so a variable can switch between borrowing and owning:

```
mut a := "A";
b := "B";
mut v := mut a;      // borrows a for changing
v = b;               // now borrows b for reading
v = mut c;           // now borrows c for changing
v = own b.copy();    // now owns a new copy
v = own b;           // takes b over
```

- Only a `mut` variable (`mut` on the left) can be assigned.
- When a variable that owns a value gets a new one, the old value is freed.
- The value behind a borrow is changed through fields and methods: `v.x = 5;`, `v.push(1)`, `v.shift(1)`.
- To overwrite the whole original value, assign to its owner: `a = own b.copy();`.
- `=` never makes a hidden copy of a move type; copies are always written with `own x.copy()`.
- After `if` / a loop, a variable that may have become a borrow in one branch is treated as a borrow.
- A `mut` parameter is the exception: it is the caller's variable, so `=` on it changes the caller's value (7.2).

### 7.5 Borrows with `&`: `&T`, `&mut T`

Numbers, `bool`, `string`, function values and `copy struct` values are copied: `v := counter` is a copy, and `v := mut counter` is an error. To keep a borrow of such a value, write it as in Rust, with `&`. The same form works for every other type too (`&Player`, `&mut List<i32>`):

```
mut a := 5;
mut b := 7;
&mut i32 r = &mut a;    // or: r := &mut a;
*r += 1;                // changes `a`: the value is read and written with `*`
println("{0}", r);      // 6
mut p := &mut a;        // `mut` in front: `p` may borrow something else later
p = &mut b;
*p = 0;                 // changes `b`
```

- `&T` only reads, `&mut T` also changes. The type is written the same way everywhere: variables, parameters, results, fields, `List<&i32>`, `Option<&mut Player>`, `void fn(&mut i32)`. `T` may be a slice as well, see below.
- `*r` is the value: `*r = 5`, `x := *r`, `*r == 3`, `*q = own Player { ... }`. No `*` is needed for fields, elements and methods (`q.hp += 1`, `r[0]`, `r.toString()`), for printing and formatting (`println("{0}", r)`), for `match (r)` and `foreach (x in r)`, and for comparing two borrows (`r == s` compares the values). `r == 5` is an error, like in Rust; write `*r == 5`.
- **Two kinds of parameters change a value of the caller.** With `&mut` in the type, a number is written through `*`; with just `mut` it is not. The call is written like the parameter:

```
void fn inc(&mut i32 p) { *p += 1; }           // inc(&mut a);
void fn inc2(mut i32 p) { p += 1; }            // inc2(mut a);
void fn heal(&mut Player p) { p.hp += 1; }     // heal(&mut player);
void fn heal2(mut Player p) { p.hp += 1; }     // heal2(mut player);
```

- A borrow that exists is passed by its name, `inc(r)`, `heal(q)`, and can be used again after the call (Rust's reborrow). It also fits the other kind of parameter: `inc2(mut r)`, `heal2(mut q)`, and `show(q)` for `Player p`. In the same way `Option<&mut Player>` and the result of a `mut Option<Player> fn` (§7.6) fit each other. A copy of the value still needs `*`: `i32 x = *r;`.
- The rules of §7.7 hold as for every borrow: while `r` is used later, `a` cannot be changed (with `&mut` not even read), `r` cannot outlive `a`, and a function returns only a borrow of what its parameters lend (§7.6, §7.9). `&T` is copied; `&mut T` is given away with `own r`.
- **A new value may be borrowed too:** `show(&5)`, `inc(&mut count())`, `&MAX` with a `const`. The value lives to the end of the statement, with `r := &count();` to the end of the block, like in Rust. `r = &count();` for an older variable and `return &count();` are errors. A `static mut` cannot be borrowed.
- **A borrow of a constant value lasts for the whole program**, like in Rust: `return &5;`, `return &MAX;`, `r = &(2 * MAX);`, `list.push(&5)`. The value must be made only of literals, `const`s (global ones and those declared inside a function), operators on whole numbers, arrays, tuples, structs and enum values of them, or be a field or an element (`&TABLE[1]`) of a `const`, and need no cleanup. It holds only for reading: `return &mut 5;` is an error.
- **`&mut` of a `const` borrows a temporary copy**, so `inc(&mut MAX)` does not change `MAX`. The compiler reports it as a warning; the program still runs.
- **Slices:** `&i32[]` is Rust's `&[i32]` and `&mut i32[]` is `&mut [i32]`. It is made from a part of an array, `&a[1..3]`, `&mut a[0..<2]`, and where a slice is expected also from the whole array, `List` or slice: `sum(&a)`, `clear(&mut list)`, `&i32[] all = &a;`. A slice `i32[] s` is a borrow already, so it fits `&'a i32[]` as it is: `return s;`, `View { data = s }`. Used like any slice (`s[0] = 1`, `s.len`, `foreach (mut x in s)`), without `*`. The older `i32[]` / `mut i32[]` means the same borrow and is called without `&` (`sum(a)`, `clear(mut a)`); a value of either form fits a parameter of the other: `old(s)`, `oldClear(mut s)`, `sum(&t)`. `&mut &i32[]` borrows the slice variable itself (Rust's `&mut &[i32]`): `*s = &(*s)[1..$];` moves it on.
- **In generic code `&T` and `&mut T` work for every `T`**, and the call looks the same for numbers and structs:

```
struct Slot<T> { &mut T r; }
void fn put<T>(&mut T place, own T value) { *place = own value; }
put(&mut n, 7);                         // T = i32
put(&mut player, own newPlayer());      // T = Player
```

  So `match (list.getMut(0)) { Some(x) => { ... } None => { } }` gives `&mut i32 x` for a `List<i32>` (`*x += 1`) and `&mut Player x` for a `List<Player>` (`x.hp += 1`). A borrow `&T` itself is `Printable` when `T` is, but it is not `Equatable`: `f<T>(T a, T b) where T : Equatable` cannot be called with borrows.
- Where a raw pointer is expected, `&x` makes one: `*mut i32 p = &mut x;` (section 15).

### 7.6 What a function returns

The return type says what the caller gets, and the call repeats it, just like parameters:

| Declaration | Call | The result |
|-------------|------|------------|
| `&'a Player fn best(&'a Player a, &'a Player b)` | `w := best(&a, &b)` | a **borrow** of a parameter (the default) |
| `own Player fn create(string name)` | `p := own create("Jan")` | a **new value**, owned by the caller |
| `&'a mut Player fn pick(&'a mut Player a, &'a mut Player b)` | `x := pick(&mut a, &mut b)` | a **borrow for changing** |
| `i32 fn add(i32 a, i32 b)` | `n := add(1, 2)` | simple types are always copied, never marked |

```
own Player fn create(string name) {          // struct Player { String name; i32 score; }
    return Player { name = own String::from(name), score = 0 };
}

&'a Player fn best(&'a Player a, &'a Player b) {
    if (a.score > b.score) { return a; }
    return b;
}

&'a mut Player fn pick(&'a mut Player a, &'a mut Player b, bool first) {
    if (first) { return a; }
    return b;
}
```

- A function without `own` returns a borrow, so it needs a borrowed parameter (or `this`). Returning a new value from it is an error with the hint to add `own`.
- An `own` function returns a new value, a local owner (`return result;`) or the result of another `own` function (`return make();`); returning a borrowed parameter is an error with the hint `x.copy()`.
- A `mut` function returns a `mut` parameter or a part of `mut this` (`return this;`, `return a;`).
- **`return` repeats nothing the signature already says:** no `own` or `mut` after `return` (`return this;`, `return p;`, `return Player { ... };`). The compiler still checks that the value fits the signature. `return mut x;` / `return own x;` is an error with the hint to drop the word.
- At the call, `own` and `mut` are required where the result is kept or passed on (`:=`, `=`, arguments of `own` / `mut` parameters, fields). A missing or extra marker is an error with a hint. When the result is only read – printed, compared, passed to a read-only parameter, used for a field or a method – no marker is needed: `println("{0}", own_fn())`, `show(create("Jan"))`.
- `own` is not allowed on simple return types (numbers, `bool`, functions, `copy struct`): they are always copied.
- `mut` on a simple return type (`mut i32 fn`) returns the **place** of the value, to write into: `return this.values[i];`. It is meant for `indexMut` and `derefMut` (`counts["a"] += 1`, `*c += 1`, `inc(mut counts["a"])`). Used as a value (`x := c.at(0)`, `println("{0}", ...)`) the number is copied, without a marker. A borrowed simple value (number, `bool`, simple enum) is never kept in a variable: `mut r := mut counts["a"]`, `mut r := mut c.at(0)` and `mut r := mut *g` are compile errors. Write to it in place (`counts["a"] += 10;`, `*g += 1;`) or pass it to a `mut i32` parameter (`bump(mut counts["a"], 10)`, `inc(mut *g)`, `inc(mut c.at(0))`); that borrow lasts only for the call.

**`Option` of a borrow.** A function without `own` that returns `Option<T>` of a move type returns `None` or a **borrow** of the value inside, like Rust's `Option<&T>`: `Option<Player> fn find(this, string name) { ... return Some(this.items[i]); ... }`, and `mut Option<Player> fn findMut(mut this, ...)` returns `Some(mut this.items[i])` (Rust's `Option<&mut T>`). For a copied or a generic type this is written with `&mut`, which works for every type: `Option<&mut i32> fn` / `Option<&mut T> fn` and `Some(&mut this.items[i])` (§7.5). The caller reads it like any `Option` (`match`, `try`, `unwrap()`, `isSome()`, `or(...)`); `p := try this.find(name);` is the borrow itself, and a borrow for changing is marked as with a call: `p := mut try this.findMut(name);`; a `Some(p)` binding is a borrow, and while it lives the source cannot change. `Some(x)` there must be a place (a field, an element, a parameter), not a new value and not a local variable. For a copy type (`Option<i32> fn get(...)`) a read-only `Option` is a copy, as before.

Lifetimes are hidden and inferred, like Rust's lifetime elision. This holds for borrows (`Player fn`) and for results that only **carry** a borrow (`string fn`, a struct with a `string` field, `Option<string>`, §7.8):

1. A method that borrows `this` gives a result tied to `this`; returning something borrowed from another parameter is an error.
2. Otherwise, with one borrowed parameter, the result borrows from it.
3. With several borrowed parameters (and no `this`) it is not clear which one the result borrows from: like in Rust, this is an error, and the signature must name it with a lifetime (§7.9): `string<'a> fn longer(string<'a> a, string<'a> b)`. A result that borrows nothing (`bool fn same(string a, string b)`) needs nothing.
4. A borrow of a local variable cannot be returned. Text that lives for the whole program (a literal, `const`, `static`) can always be returned.
5. A result whose type borrows only through a type parameter (`own T fn remove(mut this, i32 i)` of `List<Token>`) borrows what the values given to the call hold, not the receiver itself (like a Rust `T` carrying its own lifetime).

### 7.7 Rules

1. At any time a value can have **either** any number of read borrows, **or** exactly one `mut` borrow.
2. `mut` borrows can only be taken from something that may be changed: a `mut` variable, an `own` or `mut` parameter, or a `mut` borrow (which is then lent again).
3. While a value is borrowed it cannot be given away (`own`) or changed, and while it is borrowed with `mut` it cannot even be read directly.
4. **A borrow lasts until its last use** (non-lexical lifetimes):
   ```
   mut text := "hello";
   view := text;
   println("{0}", view);      // last use of view
   text += "!";      // OK
   ```
   The clean-up of a value with `Drop` is a use too: what it borrows stays borrowed until it ends (§16.7).
5. A borrow passed to a function is lent only for the call. Passing the same variable twice with `mut` in one call is an error.
   The receiver of a `mut this` method is lent for changing only when the method starts, after its arguments were evaluated (Rust's two-phase borrows), so they may read it:
   ```
   list.push(list.len());            // OK
   player.heal(player.missing());    // OK, also for your own types
   text.append(text);                // error: the argument keeps a borrow of `text`
   add(mut list, list.len());        // error: `mut list` is lent at once
   ```
   This holds for a receiver reached without a call: a variable, its field, an element of an array or a slice. `derefMut` of a wrapper (`box.heal(box.hp)`, `list.swap(0, list.len() - 1)`) and `indexMut` or an element of a `List` (`list[0].heal(list.len())`) run before the arguments, so there it stays an error, as in Rust; store the value in a variable first.
6. Borrowing a field borrows only that field, as in Rust: `change(mut this.a, this.b)`, `foreach (mut x in this.items) { this.count += 1; }` and `q := &mut p.pos;` while `p.name` is read are all fine. The same field twice, or a field and the whole struct, stays an error, and so does a method call on the struct (`change(mut this.a, this.sum())`): the method borrows all of `this`. This holds for fields inside fields and for the parts of a tuple. Which element of an array is meant is not known (`mut a[0]` and `mut a[1]` meet), the fields of a union share one place, and what is reached through a `Deref` or an indexer (`Box`, `List`, your own type) borrows the whole wrapper.
7. Borrowing from a borrow points to the same data (`w := v` borrows what `v` borrows); while `w` is used, `v` cannot change it. The same holds for a borrow out of a field that only borrows itself (`x := r.p`, `&r.p.score` with `&Player p;`): the owner of the data stays borrowed, also after `r` ends. Such a value cannot be given away (`own r.p`), it belongs to someone else.

### 7.8 Values that borrow text

A `string` borrows the text it shows. A value that holds a `string` borrows that text too – a struct with a `string` field, a tuple, `Option<string>`, `List<Token>` – without writing anything (Rust would write `struct Token<'a>`). The compiler follows each value back to the text it came from:

```
struct Token { string text; i32 line; }
own Token fn token(string s) { return Token { text = s, line = 1 }; }

src := own String::from("let x");
t := own token(src);              // t borrows src
mut list := own List<Token>::new();
list.push(own t);                 // now list borrows src too
drop(own src);                    // error: `src` is borrowed
println("{0}", list.len());                // ... because list still holds it
```

- A value remembers its source whatever way the text got into it: a field of a struct literal (`own Token { text = src, line = 1 }`), an argument stored through `mut` (`list.push(...)`, `map.getMut(k).unwrap().push(src)`), `*b = ...` on a `Box`, or `mem::swap(mut a, mut b)`, after which each of them borrows what the other one held. The result of a method with `own this` borrows what `this` held.
- While such a value is used, its source cannot be changed or given away; the borrow lasts until the last use, as in §7.7. A `List`, `Box` or another value with `Drop` is used until its end, when it is cleaned up (§16.7), so its source must also be declared before it.
- A value cannot outlive its source: keeping it after the block where the source ends is an error (`` `t` borrows `s`, which no longer exists ``).
- A literal, `const` or `static` text lives for the whole program, so a value holding only such text borrows nothing.
- Storing borrowed text into something that lives longer (a field of a parameter, a global) is an error.

### 7.9 Writing lifetimes: `&'a T`, `Token<'a>`

Where the hidden rules of §7.6 do not say what you mean, name the lifetime. A lifetime is a name with `'`, and like in Rust it stands in only two places:

- **right behind `&`**: `&'a Player p` (a borrow for reading), `&'a mut Player p` (for changing), `&'a i32 n`, `&'a u8[] data`, `&'a this`, `&'a mut this`. A type with a lifetime of its own borrow always has the `&`; the short forms `Player p` and `mut Player p` stay for the many places that need no lifetime.
- **in `<>` behind a type that holds borrows**: `string<'a>`, `own Token<'a> t`, `Option<string<'a>>`, `Iter<'a, T>` (lifetimes come first). `&'b Token<'a> t` says both: the token is borrowed for `'b`, its text for `'a`.

```
string<'a> fn pick(string<'a> text, string sep) { ... }      // the result borrows only `text`
&'a mut Player fn first(&'a mut Player a, mut Player b) { ... }

struct Pair<'a, 'b> { string<'a> first; string<'b> second; } // two different texts
struct Lexer { string<'src> text; i32 pos; }
impl Lexer {
    Option<string<'src>> fn next(mut this) { ... }           // tied to the text, not to the lexer
}
```

- A function declares its lifetimes by using them; there is no `fn pick<'a>(...)`.
- **A `struct` or an `enum` with two or more lifetimes declares them** behind its name: `struct Pair<'a, 'b> { ... }`, and every field that borrows then says which one it means. With one lifetime the declaration may be written or left out (`struct Lexer<'src>` = `struct Lexer`), and with none written at all the type has one hidden lifetime (§7.8).
- **The lifetimes of one type are followed separately**: what comes out of `pair.first` borrows only the first text.
  ```
  string<'a> fn left(Pair<'a, 'b> p) { return p.first; }   // `return p.second;` is an error
  a := own String::from("left");
  mut string l = "";
  {
      b := own String::from("right");
      p := own Pair { first = a, second = b };
      l = left(p);
  }                                                          // `b` ends here, `l` does not mind
  println("{0}", l);
  ```
- Where such a type is written without `<>` (`Pair p`), nothing is known about which is which. A result that borrows from it then needs the names (`string<'a> fn left(Pair<'a, 'b> p)`); a wrong number of names is an error.
- With a lifetime on the result, the result borrows only from the parameters with the same name; returning anything else is an error. A lifetime of the struct (`'src`) ties the result of its method to what `this` holds, so the method can be called again while the result is used (`a := lx.next(); b := lx.next();`). In an `impl` the lifetimes have the names from the struct, or those written in its header (`impl Pair<'x, 'y> { ... }`).
- A name used only once in a signature is an error (it ties nothing; it catches typos), unless it is a lifetime of the struct or the trait. A lifetime on something that borrows nothing (`i32<'a>`) is an error.
- `this` may have a lifetime too, `&'a this` and `&'a mut this` (Rust's `&'a self`): the result with the same name borrows the value the method is called on. It is needed where the result alone would not say it: next to other borrowed parameters (`string<'a> fn pick(&'a this, string other)`), and in a trait whose result is a type of the implementation (`own Iter<'a> fn iter(&'a this);` in `Iterable`), so that generic code knows that `t.iter()` cannot outlive `t`. An `impl` need not repeat it. Without a lifetime there are two ways to write the receiver, as for parameters: `this` / `mut this`, and `&this` / `&mut this`. Callers see no difference, a trait may use one and its `impl` the other. In the body `this.x` needs no `*` in either; in a method with `&this` the name `this` is a `&T`, so it is given on as it is (`show(this)` for a `&T`, `return this;`) and the whole value is `*this` (`*this = own P { ... };`). With plain `this` these are `show(&this)` and `this = own P { ... };`.
- `'static` is what lives for the whole program (a literal, `const`, `static`): `Result<i32, string<'static>> fn parse2(string a, string b)` may return only such text. The same goes for a borrow of a `static` (not `static mut`): `&'static Config fn defaults() { return &DEFAULTS; }`; a function with parameters may return it too (`return NULL;` in an indexer that has nothing to give).
- On a local variable a lifetime is allowed but adds nothing yet; the compiler infers it.
- Traits may have lifetimes too (§16.6).
- The older forms with the lifetime in front of the type (`'a Player p`, `'a mut Player p`, `'a string s`, `own 'a Token t`) are errors whose help shows the new one.

### 7.10 Fields that borrow: `&Player p;`

A field (or data in an enum variant) whose type starts with `&` is a **borrow**; without it the field owns its value:

```
struct View { &Player p; }                   // borrows a Player for reading
struct Edit { &mut Player p; i32 step; }     // borrows for changing
enum Pick { Left(&mut Player), Nobody }

mut pl := own Player { name = own String::from("Ann"), score = 3 };
v := own View { p = &pl };                   // `pl` is borrowed while `v` is used
mut e := own Edit { p = &mut pl, step = 2 }; // nothing else may use `pl` meanwhile
e.p.score += e.step;                         // writes into `pl`
e.p = &mut other;                            // the field now borrows `other` (`pl` is not touched)
```

- A lifetime is written only where it is needed (§7.9): `&'a Player p;` in `struct Two<'a, 'b> { &'a Player p; string<'b> note; }`. With and without it the field is the same borrow (§7.5), and its value is written `&pl` / `&mut pl`.
- The struct borrows what its fields borrow (§7.8), so the usual rules hold: the source cannot be changed (read borrow) or used at all (`&mut`) while the struct is used, and the struct cannot outlive it.
- `v.p` is the borrow, and `v.p.score` reads through it. Changing through it (`e.p.score = 1`, `e.p.bump()`) needs a field with `&mut` and a struct that is not itself lent only for reading (`this`, a plain parameter). As in Rust the variable needs no `mut` for it, only for putting another borrow into the field (`e.p = &mut other`).
- A struct with a `&mut` borrow cannot be copied (`.copy()` is an error, like Rust's `&mut`); it is given away with `own`. A struct with read borrows copies the borrows.
- A method returns a borrow of what the struct borrows: without a lifetime the result borrows `this` (`&mut Player fn get(mut this) { return this.p; }`). With the struct's lifetime it borrows the source itself and `this` may end: `&'a mut Player fn intoMut(own this) { return this.p; }`. Like Rust, this needs `own this` when the lifetime is that of a borrow for changing (through `this` / `mut this` it would give two borrows for changing).
- `match` on a value lent only for reading gives a borrow for changing inside it only for reading (Rust's `&&mut T`).

---

## 8. Functions

### 8.1 Declaration

```
i32 fn add(i32 a, i32 b) {
    return a + b;
}

void fn log(string text) {
    println("{0}", text);
}
```

- Form: `ReturnType fn name(params) { body }`. `void` is written explicitly.
- Parameters: `[mut | own] Type name` (section 7.1). A plain parameter is read-only inside the function, also for copy types; to compute with a changed copy, copy it into a local variable (`mut n := x;`).
- `return` is required; a non-`void` function must return on every path.
- The library function `println("{0}", value)` prints a value (numbers, `bool`, text, enums, arrays, tuples, `Printable` structs); the first argument is always a format text: `println("{0} + {1}", a, b)`, `println("")` (§12.2).
- `own x.copy()` makes a new, independent copy of every value whose type has the trait `Clone` (§16.7): almost all of them have it by themselves; a type with `Drop` only from its own `impl Clone`. A struct cannot declare a method with this name in another way.

### 8.2 Function types and values

A function type is a declaration without name and parameter names: `i32 fn(i32, i32)`. Parameter modes are part of the type: `void fn(mut i32)`, `void fn(own string)`, and so is the kind of result: `own string fn(string)`, `Player fn(Player, Player)`, `mut Player fn(mut Player)`. Each `fn(...)` turns the type on its left into a function returning it:

```
i32 fn(i32, i32) f = add;        // a function as a value
i32 fn apply(i32 fn(i32) f, i32 x) { return f(x); }
i32 fn(i32) fn make(bool neg) { ... }   // returns a function
make(false)(5);
```

Functions are copied, cannot be compared and cannot be printed.

A parameter whose function gives a new value is written `own T fn() make` (e.g. `void fn fill(own Config fn() load)`): a function itself is always copied, so `own` in front of a function type belongs to its result.

### 8.3 Lambdas

```
triple := i32 fn(i32 x) => x * 3;                  // short form
check := bool fn(i32 x) => { return x > 0; };      // block form
hello := void fn() => { println("ahoj"); };
```

A lambda can also use the variables of the function around it (§8.4).

In the block form the body is an ordinary block: every statement ends with `;`, also the last `return` before `}`, and the whole declaration ends with `;` after the `}`. A missing `;` right before `}` is reported as `missing ;` (anywhere in the program, not only in lambdas).

### 8.4 Closures

A lambda may use the variables of the function around it. Like in Rust, it borrows each of them by itself, only as strongly as its body needs: for reading, for changing (then the variable must be `mut`), or it takes the variable when the body gives it away. Of a struct or a tuple it keeps only the fields it uses. With **`move`** in front it takes everything it uses (a copy of simple values, a borrow stays the same borrow):

```
limit := 10;
isBig := bool fn(i32 x) => x > limit;          // `limit` is borrowed for reading
mut count := 0;
mut add := void fn() => { count += 1; };       // `count` is borrowed for changing
add();
name := own String::from("Jan");
hello := move void fn() => { println("Hello {0}", name); };   // `name` belongs to the closure now
```

- The usual rules of borrowing hold (§7): while the closure is used later, `limit` cannot be changed and `count` cannot be used at all; the closure cannot outlive what it borrows.
- A closure that changes something must be in a `mut` variable to be called (or to be lent with `mut add`), like in Rust. Calling a closure that gives something away takes the closure itself: it can be called only once.
- Only the used fields are kept (as in Rust 2021): with `mut add := void fn() => { p.score += 1; };` the field `p.name` stays free, and `move` with `p.name` takes that field and leaves the others. All of the value is kept when the body uses all of it (also by a method call, `p.hit()`), and where §7.7 rule 6 does not tell parts apart (an element of an array, a `union`, through `Box` or another `Deref`), of a `#[packed]` struct, and when a field would have to be taken out of a value with `Drop`. `move` with a borrow (`this`, `mut Player p`) or with a field that holds one (`&mut Player p;`) gives on the borrow itself: one for reading is copied, one for changing belongs to the closure from then on, so the variable or field cannot be used any more, as in Rust (without `move` it is only lent); the other fields stay free.
- What the closure took ends with it. It is copied like a number when everything it keeps is (a borrow for reading is, a borrow for changing is not).
- Every closure has a type of its own, which cannot be written. Nothing is allocated on the heap and calls are direct. A lambda that uses nothing from outside stays a plain function and fits `bool fn(i32)`; a closure does not.
- `move` is not a reserved word: a variable or a function may still be called `move`.

A function takes any function or closure through a type parameter and one of three traits, written like a function type with the result in front:

```
i32 fn count<F>(i32[] items, F test) where F : bool Fn(i32) {
    mut n := 0;
    foreach (x in items) { if (test(x)) { n += 1; } }
    return n;
}
void fn each<F>(i32[] items, mut F action) where F : void FnMut(i32) {
    foreach (x in items) { action(x); }
}
own String fn once<F>(own F make) where F : own String FnOnce() { return make(); }

count(items, bool fn(i32 x) => x > limit);
count(items, isOdd);                              // a plain function fits too
mut sum := 0;
each(items, void fn(i32 x) => { sum += x; });     // written in place: no mark
mut addTo := void fn(i32 x) => { sum += x; };
each(items, mut addTo);                           // a closure in a variable: `mut`, like any other value
```

| Trait | Given by | Called through |
|-------|----------|----------------|
| `Fn` | closures that only read, all functions | `F f`, `mut F f`, `own F f` |
| `FnMut` | also closures that change what they use | `mut F f`, `own F f` (in a `mut` place) |
| `FnOnce` | every closure | `own F f`, once |

- Which traits a closure has follows from its body; `Fn` includes `FnMut`, and `FnMut` includes `FnOnce`. They cannot be implemented with `impl` (as in stable Rust). The result is marked as in a function type: `own String Fn(i32)`, `mut T FnMut()`.
- Type parameters are found from the closure too: `own List<U> fn map<T, U, F>(T[] items, F f) where F : own U Fn(T)`.
- A lambda or the name of a function written directly as the argument of a `mut F` / `own F` parameter has no mark, as it is a new value; a closure in a variable is marked `mut add` / `own add` as usual.
- A struct can keep a closure: `struct Button<F> where F : void Fn() { F onClick; }`, called `button.onClick()`. The call uses only that field, like `(button.onClick)()`; a method uses the whole value.

Limits: a function cannot return a closure it made, and closures of different types cannot be in one list (the types have no name; a type for "any closure" is planned); a pack `args...` cannot be used in a lambda; a lambda cannot store something borrowed inside it in a variable from outside.

### 8.5 Contracts: `req` and `ens`

After the header (and after `where`) a function can say what must hold when it is called, `req`, and what holds when it returns, `ens`:

```
i32 fn get(i32[] a, usize i)
    req a.len > 0, i < a.len
{
    return a[i];
}

const i32 fn square(i32 x) req x < 1000 ens result >= 0 { return x * x; }

i32 fn answer() req true { return 42; }
```

A function with a contract is a **proven function**: the compiler proves it when the program is compiled. What is proven, and nothing more:

- **indexes**: every `a[i]` and `a[x..y]` in its body is in range, so the program does not check it any more;
- `req` of every function it calls;
- its own `ens`, at every return.

What cannot be proven is a compile error that says why, if possible with an example (`it can be 7 when the length is 3`). Overflow, division by zero, `unwrap` and `panic` **stay checked at run time**, also in a proven function; a loop or a recursion that never ends is not reported.

- The compiler follows the values through the body: a condition of an `if` or a loop holds inside it, `ens` of a called function holds after the call. What stays true in a loop (`i <= a.len`) it finds by itself in ordinary loops; there is no way to write it yet.
- **A proven function may call only proven functions.** A function of the same program without a contract is proven when a proven one calls it, as if it had `req true`; the error is shown in it, with a note about who calls it. A function from the standard library (`println`, `l.push(x)`), a C function, a function in a variable or a method known only by its trait cannot be called there. The length of a `List` is not known to the proof: borrow its elements in an ordinary function (`i32[] s = list;`) and give the proven one the slice.
- **An ordinary function may call a function with `req` freely.** Where the compiler proves `req`, nothing is checked; elsewhere it is checked at the call when the program runs, and the program stops with `` `get` needs `i < a.len` `` at the place of the call. So does a call through a function value, and the interpreter checks every call.
- In a condition numbers have no size: `i + 1` cannot overflow there. For a `mut` parameter `ens` speaks about its value after the call, for the others about the value they were given.
- The compiler does not prove what C code or raw pointers in `unsafe` do to the variables they were not given, nor what a `drop` called at the end of a block does.

**`#[proof(trusted)]`** before a function or a method says: *take it as proven, I vouch for it*. The body is not proven, its indexes are checked at run time, and `req` and `ens` (when it has them) are believed. It can also be before a C function (§18.2), which nobody can prove: without the mark a proven function cannot call it, and a contract on it is an error. `req` is proven or checked at its calls like everywhere else. `flint check --trusted` lists all functions with the mark.

```
extern "C" {
    #[proof(trusted)] i32 fn getTime();
    #[proof(trusted)] i32 fn adc_read(i32 pin) req pin >= 0, pin < 40 ens result >= 0;
}
```

The proofs are made by a **solver**, a separate program that the compiler runs (like `clang`): [cvc5](https://github.com/cvc5/cvc5/releases) or [Z3](https://github.com/Z3Prover/z3/releases). It is one file (`cvc5.exe`): put it next to `flint` or into a folder on `PATH`. The compiler takes cvc5, and Z3 when there is no cvc5; `FLINT_SOLVER` chooses another one (`z3`, `cvc5` or a path). A program without contracts does not need any.

When the solver finds no answer in time, the thing is not proven. Each solver is good at something else, so one can prove a complicated function that the other cannot; neither accepts a function that is wrong.

- Each of the two words is written at most once, `req` before `ens`; conditions are separated by commas and each of them is a `bool`. `req true` asks for nothing; `req` without a condition is an error.
- The conditions see the parameters, `this`, type parameters, globals and functions, not the variables of the body. In `ens`, `result` is the returned value (not in a `void` function); a parameter must not have that name when `ens` uses it.
- A condition only reads: it cannot change anything (`x++`, `mut x`), give a value away (`own x`) or use `try`.
- A struct value in a condition is written in parentheses, `req p == (Point { x = 1, y = 2 })`, because `{` starts the body (like after `if` in Rust).
- `req`, `ens` and `result` are not keywords: elsewhere they are ordinary names.
- Contracts belong to functions and to methods of a plain `impl`; methods of traits cannot have them yet. An `extern "C"` function with a body can have them too; when C calls it, its `req` is always checked.

### 8.6 Functions inside functions

A function can be written in the body of another one, in the same way as anywhere else (Rust's inner `fn`):

```
void fn main() {
    println("{0}", fact(4));             // 24

    i32 fn fact(i32 n) {
        if (n < 2) { return 1; }
        return n * fact(n - 1);
    }
}
```

- It is seen only in the block it is written in, in all of it: it can be called above the place where it is written, it can call itself, and the functions of one block can call each other. Two functions of one block cannot have the same name; one that has the name of a function from outside hides it there.
- **It does not see the variables around it**, nor `this`, `Self` and the type parameters of the function around. What it needs, it gets as a parameter; a closure (§8.4) sees the variables, but cannot call itself. It does see the `const`s and functions of the blocks around it, and everything the file sees.
- It is an ordinary function: it can have its own type parameters, `const`, `unsafe`, `extern "C"`, a contract and attributes, and be used as a value (`f := fact;`). It costs nothing: it is compiled like a function of the file. `pub` is not written on it.
- As with a function of the file, a variable cannot have its name where it is seen.

---

## 9. Structs and enums

### 9.1 Declaration

```
copy struct Point {
    i32 x;
    i32 y;
}

struct Person {
    string name;
    i32 age;
}
```

- Fields are written `Type name;`. A field can be a struct, a tuple, a `Result` or a function type; a field always owns its value.
- A plain `struct` is **never copied implicitly**, whatever its fields (even only numbers): it is borrowed by default, moved with `own`, and copied only explicitly with `own x.copy()`. Adding or removing a field therefore never changes how the struct behaves.
- `copy struct` is an opt-in for small math-like types (`Vector2`, `Color`): it is copied like a number (`b := a` is a copy, `own` is not needed, it cannot be borrowed locally). It may only contain copy types (numbers, `bool`, function types, other copy structs, tuples of copy types); any other field, e.g. a `string`, is an error that names the field.
- A struct is always a plain value stored in place (in a variable, field or tuple), never automatically on the heap. There is no `new`. Heap data comes only from library types (`std::heap`: `Box`, `List`, `String`, §17.7), so programs for small embedded devices can do without them (`--no-heap`).
- A struct cannot contain itself (it would have infinite size).

### 9.2 Values and fields

```
mut p := Point { x = 1, y = 2 };     // every field must be set
p.x = 5;                              // p must be `mut`
line.a.x = 99;                        // nested fields
r := mut jan;                         // Person is a plain struct: a borrow for changing
r.age = 31;                           // through a borrow: the same `.`
```

A single field can be read, borrowed, or **given away** out of a variable that owns its value (a partial move, like Rust): `n := own p.name;`, `take(own p.name)`, or a method with `own this` called on the field (`p.name.intoBytes()`). After that:

- the other fields of `p` can still be used (`p.score`), but neither the field nor `p` as a whole (`show(p)`, `own p`, `p.copy()`) – a compile error names the field that is gone;
- assigning the field again (`p.name = own String::from("Eva");`) makes `p` whole again;
- when `p` ends, only the fields it still has are cleaned up.

A field cannot be given away out of a borrow (`Player p` parameter, `r := jan`), out of a global, out of an array element, or out of a struct with `Drop` (it is cleaned up as a whole); give away a copy then: `own p.name.copy()`.

### 9.3 Methods

Methods are written in `impl` blocks. Like a parameter, `this` is read-only by default:

```
impl Point {
    Point fn origin() { return Point { x = 0, y = 0 }; }   // no this
    i32 fn sum(this) { return this.x + this.y; }            // reads
    void fn shift(mut this, i32 dx) { this.x += dx; }       // changes
}

impl Person {
    i32 fn retire(own this) { return this.age; }            // takes the person over
}
```

| Declaration | Call | Effect on the variable |
|-------------|------|------------------------|
| `fn origin()` | `Point::origin()` | – |
| `fn sum(this)` | `p.sum()` | lent for reading |
| `fn shift(mut this, ...)` | `p.shift(1)` | lent for changing, `p` must be changeable (`mut` variable, `mut` borrow or `mut` parameter) |
| `fn retire(own this)` | `jan.retire()` | given away (copy structs are copied) |

- The receiver of a method is **not** marked at the call (`list.push(1)`, `jan.retire()`), as in C# or Java. The checker still enforces the rules; an error message points at the call that changed or gave away the value.
- Methods can be called on a temporary value (`make().sum()`, `(Counter { n = 0 }).inc()`). A temporary lives until the end of its statement (`;`) – then it is cleaned up (`Drop` runs there) – so a borrow of it cannot be kept in a variable: `x := make().first();` is an error with the hint to store the value first (like Rust's "temporary value dropped while borrowed").
- **Chaining:** a method that returns a borrow for changing (`mut Builder fn add(mut this, i32 n) { ...; return this; }`) passes it on to the next call, like Rust's `&mut self`: `b.add(1).add(2);` changes `b` (which must be changeable). A method that returns a read-only borrow cannot be followed by a `mut this` method.
- A method with `own this` needs a value it can take: a variable that owns it, a field of one (see 9.2) or a new temporary value. Called on the result of a function that only lends a value (`t.first().consume()`), it is an error, like Rust's "cannot move out of a reference".
- A field holding a function is called like a method: `button.on_click()`.
- A method and a field of a struct cannot have the same name.
- A struct can be printed and compared once it implements `Printable`, `Equatable` or `Comparable` (section 16).

**Constants of a type** (Rust's associated constants) are written in `impl` too and used as `Type::NAME`, inside the `impl` also as `Self::NAME`:

```
impl Player {
    pub const i32 MAX_HP = 100;
    const usize SLOTS = 4;                              // without `pub`: only for this file
    const Player HERO = Player { hp = Self::MAX_HP };   // a value of any type
}

p := own Player { hp = Player::MAX_HP };
i32[Player::SLOTS] items = [0; Player::SLOTS];          // also as a length
```

- The value follows the rules of every `const` (§5.2): it is known when compiling, each use is a new value, and it may use other constants in any order. `static` in an `impl` is an error, as in Rust.
- Structs, enums and generic types can have them (`Buffer<u8, 4>::SIZE`); an alias of the type works as well. A variant of an enum comes before a constant of the same name.
- In a generic `impl` the value may use the type parameters (`impl<T, usize N> Ring<T, N> { const usize BYTES = N * 2; }`). Like in Rust, such a constant is a count or a length only where the types are known (`[0; Ring<u8, 4>::BYTES]`, not `[0; Self::BYTES]` inside the `impl`). In a type (`u8[...]`) give it a name first: `const usize M = Ring<u8, 4>::BYTES;`.
- **A value that cannot be computed is a compile error** (§5.2). One that depends on a type is computed for every type the program uses it with; a constant of a type that nothing uses is not computed, as in Rust.
- Constants of traits: §16.6.

### 9.4 Enums

An enum is a type whose value is one of a fixed list of **variants**. The simple form works like in C#; a variant can also carry data, like in Rust.

```
enum Color { Red, Green, Blue }

enum Status : u8 {          // the type of the numbers (optional)
    Ok = 1,
    Warning = 2,
    Error = 255,
    Unknown = 0,
} = Unknown;                // the default for `(Status)n` (optional)

enum Shape {
    Circle(f64),            // values in ( )
    Point(f64, f64),
    Rect { f64 w, f64 h },  // named fields in { }, written like parameters
    Empty,                  // no data
}
```

**An enum without variants** (`enum Never { }`, like Rust) has no values at all. It stands for something that cannot happen: `std::core` has `pub enum Infallible { }`, so `Result<T, Infallible>` is always `Ok` (a GPIO pin that cannot fail). `match` on such a value needs no arms (`match (e) { }`); `: type`, numbers and a default are not allowed on it.

**Values.** A variant is written with `::`, like every thing of a type: `Color::Red`, `Shape::Circle(2.5)`, `Shape::Point(1.0, 2.0)`, `Shape::Rect { w = 2.0, h = 3.0 }` (every field must be set, like in a struct). The name of an enum cannot be used as a variable name.

**Reading the data – `match`.** The data of a variant is only reachable through `match`. It must handle every variant, or end with `_` for all the others:

```
f64 fn area(Shape s) {
    match (s) {
        Shape::Circle(r) => { return 3.14 * r * r; }
        Shape::Rect { w, h } => { return w * h; }
        _ => { return 0.0; }
    }
}
```

- Patterns: `Shape::Circle(r)` names the values in order (`_` skips one, the count must match); `Shape::Rect { w, h }` names fields (any subset, in any order); `Shape::Empty` or `Shape::Circle` without names when the data is not needed; `_` for every other variant (it must be the last arm). The enum name may be left out: `Circle(r) => ...`.
- A variant handled twice, a missing variant (without `_`) and an arm after `_` are errors.
- `match` **borrows** the value: the names read the data of the variant (copy types are copied) and the value can be used again after `match`. While a name holds a borrowed part (e.g. a `string`), the enum cannot be changed or given away. A new value (`match (make()) { ... }`) belongs to the arms, so its data is owned there.
- **`match (mut x)`** lends the value for changing (like Rust's `match` on `&mut`): the names of data that is not copied (`List`, `String`, structs) are borrows for changing, so `A(items) => { items.push(1); }` changes the list inside `x`. Numbers, `bool` and other copy data are still copies (`match` does not lend them); to change one, put a new variant in its place after the `match`. `x` must allow changes (a `mut` variable, `mut this`, a `mut` parameter), and nothing else may use it while the names live. A method with `mut this` can return such a borrow: `mut Option<List<i32>> fn items(mut this) { match (mut this) { A(l) => { return Some(mut l); } _ => { return None; } } }`.
- `match` on a `Result` stays as in section 11 (`Ok(v)` / `Err(e)`).

**Several patterns, short arms.** Like in Rust, `|` puts more patterns into one arm, and an arm that does one thing needs no block:

```
match (day) {
    Sat | Sun => println("free"),
    Fri => { println("almost"); }
    _ => println("work"),
}
```

- Every pattern of an arm must give the same names with the same types, because the arm uses them for all of them: `Circle(r) | Ball(r) => ...`; `Ok(_) | Err(_)` and patterns without data go together freely.
- Without a block an arm holds one expression (`println(...)`), a change (`Up => y -= 1`), `return x`, `break` or `continue`, and ends with `,` (not needed before `}`). After a block the `,` can be left out.

**`match` with a value.** Where a value is needed, `match` gives the value of the arm that fits, like in Rust:

```
name := match (day) { Sat => "saturday", Sun => "sunday", _ => "work" };
area := match (s) {
    Circle(r) => 3.14 * r * r,
    Rect { w, h } => w * h,
    Empty => return 0.0,      // leaves the whole function
};
```

- It can stand anywhere an expression can: `f(match (x) { ... })`, `return match (x) { ... };`, a field of a struct, another arm.
- After `=>` stands either the value or a block `{ ... }` with statements. The value of a block is its last line without `;`, like in Rust: `Sat => { println("hurrah"); "saturday" }`; a `match` as the last line gives its value too. A block can also leave: `return` (it always ends the whole function), `break`, `continue`, `panic(...)`. A `;` after the last value is an error with a hint, because the arm would give nothing. Only the arms of a `match` whose value is used have such a last line: functions, closures, `if` and the arms of a `match` statement do not (unlike in Rust), there every statement ends with `;`.
- Every arm must give the same type. A number without a type of its own, `None` and similar values take the type from the place (`u8 n = match ...`) or from the other arms. An arm that goes on without a value is an error, and so is a `match` whose arms all leave.
- The values follow the rules of the place where the `match` stands, as if each was written there: `x := match (d) { Mon => a, _ => b };` borrows `a` or `b` (both, for the compiler); `Mon => own a` gives it away; a new value is marked `own` where that is needed elsewhere too (`x := match (d) { Mon => own make(), ... };`), and at `return` nothing is marked. One arm that borrows and another that makes a new value do not go together.
- A value cannot borrow something that ends with its arm: in `{ p := own make(); p }` and in `match (make()) { A(p) => p, ... }` the value belongs to the arm, write `own p` (at `return` just `p`, as elsewhere).
- In the value of a `const` or a `static` every arm must be just a value. In conditions of contracts (`req` / `ens`) `match` cannot be used yet.

**Copy or move.** An enum **without data** (only variants like `Red`) is copied like a number. An enum **with data** follows the struct rules (section 9.1): it is never copied implicitly – it is borrowed by default and moved with `own`; `copy enum Pos { At(i32, i32), Nowhere }` makes it a copy type, allowed only when all its data are copy types. `copy` on an enum without data is an error ("not needed").

**Numbers.** Only enums without data have numbers. Without `= n` the variants are numbered like in C#: the first is 0, every next one is the previous + 1 (`enum Level { Low = 10, Mid, High }` gives 10, 11, 12). Two variants with the same number are an error. The type after `:` must be an integer type and every number must fit into it; without it the compiler picks `i32` (or `i64` / `u64` when the numbers need it).

**Casts and `from`:**

| Written | Result |
|---------|--------|
| `(u8)Status::Error` | the number of the variant (255); to any integer type, like an integer cast |
| `(Status)n` | the variant with number `n`; when no variant has it, the **default** (`= Unknown;`). Without a default this is an error that suggests adding one or using `from` |
| `(Status)7` | a literal must be the number of a variant (compile error otherwise), like `(u8)300` |
| `Status::from(n)` | `Result<Status, string>`: `Ok(variant)` or `Err("the number is not a value of Status")`; like `i32::parse` it is a new value, so it is kept with `own` (`r := own Status::from(n);`) |

`n` can be of any integer type. Casts are not allowed for enums with data, between two different enums, and from or to floats.

**Printing and comparing.** `println("{0}", c)` and `c.toString()` (a `String`) give the variant name (`Green`), with its data: `Circle(2.5)`, `Rect { w = 2, h = 3 }`. `==` and `!=` compare the variant and its data. Both work when the data can be printed / compared (not when a variant holds a struct or a function).

**Position of a variant.** The variants of an enum without data are counted from 0 in the order they are written – independently of their numbers:

```
enum Day : u8 { Mon = 1, Tue, Wed, Thu, Fri, Sat, Sun }
Day::Wed.index()       // 2 (the number `(u8)Day::Wed` is 3)
Day::count()           // 7
Day::fromIndex(6)      // Day::Sun; an index outside 0 .. count - 1 stops the program
```

These enums have the built-in trait `Enum` (§16.7), so generic code can use them too: `E fn last<E>() where E : Enum { return E::fromIndex(E::count() - 1); }`. `Set<E>` (§17.6) is built on it.

A recursive enum holds itself through `Box` (§17.7): `enum Tree { Leaf(i32), Node(Box<Tree>, Box<Tree>) }`.

### 9.5 Methods and traits on enums

An enum gets methods and traits exactly like a struct (sections 9.3, 16.6):

```
impl Shape {
    f64 fn area(this) {
        match (this) {
            Circle(r) => { return 3.14159 * r * r; }
            Rect { w, h } => { return w * h; }
        }
    }
    void fn reset(mut this) { this = Shape::Circle(0.0); }   // `mut this` may replace the whole value
    own Shape fn square(f64 side) { return Shape::Rect { w = side, h = side }; }   // no `this`
}

s := own Shape::square(2.0);    // a function of the enum: `Enum::name(...)`, like `Point::origin()`
println("{0}", s.area());

impl Comparable for Level { i32 fn compare(this, Level other) { return (i32)this - (i32)other; } }
println("{0}", Level::Low < Level::High);   // `<` `>` work now; `impl Printable` / `impl Equatable` replace the built-in printing / `==`
```

- `Shape::name` means a variant when the enum has one with that name, otherwise a function of the enum; a method or function with the name of a variant (or `from`) is an error. `Shape::square` without `( )` is the function as a value.
- The receiver rules are those of structs: `this` reads, `mut this` changes (the variable must be changeable), `own this` takes the value.
- `impl Printable for Shape` replaces the built-in text (`Circle(2.5)`) in `print`, `toString()` and `string::format`; `impl Equatable` replaces the built-in `==`; `impl Comparable` gives `<` `>` `<=` `>=`. Generic code with `where T : Comparable` accepts such an enum.
- A generic enum gets an `impl` like a generic struct: `impl<T> Tree<T> where T : Printable { ... }`, `impl<T> Printable for Tree<T> where T : Printable { ... }` (section 16.8).

### 9.6 Unions

All fields of a `union` share one place, so it holds one of them at a time and does not know which (like in Rust and C). It is meant for C libraries and for building blocks like `MaybeUninit` (§15.7); for "one of several values" use an `enum`.

```
extern "C" union Number { i32 i; f32 f; u8[4] bytes; }

mut n := own Number { f = 1.0 };      // a value sets exactly one field
n.f = 2.0;                            // a new value for a field is always allowed
unsafe { println("{0:X}", n.i); }     // reading a field: only in `unsafe` 40000000
```

- **Reading** or lending a field needs `unsafe`: the author vouches that the bytes there are a value of its type. Giving a whole field a new value (`n.f = v;`) and `&raw const n.f` / `&raw mut n.f` need none. `m.t.id = 3;` through a field with `Deref` reads it, so it needs `unsafe`.
- **Clean-up:** a union never cleans its fields up. So that nothing is forgotten, a field may only have a type that needs no cleaning up: a copy type, `string`, a slice or another borrow, a type with `NoDrop` (§16.7), and arrays and tuples of these. Anything else is an error; wrap it in `ManuallyDrop<T>` (§15.7) and clean it up yourself. A union may have its own `impl Drop`.
- `own u.f` in `unsafe` takes the value out; the whole union then counts as given away.
- A union is a move type; `copy union` (only copy fields) is copied like a number. It has methods and traits like a struct and can be generic (`union Slot<T> where T : Copy { ... }`). It cannot be printed or compared unless it has an `impl` for that, and `.copy()` works only for `copy union`.
- The size is that of the biggest field, the alignment that of the strictest one. That every field starts at the beginning is guaranteed only for `extern "C" union`.
- `union` is a keyword only before the name of a declaration, so a method or a variable may be called `union`.
- The interpreter has no real memory: it can read a number as another number of the same size (`f32` as `i32`); other changes of type stop the program with an error, they work only in a compiled program.

---

## 10. Tuples

A tuple holds a fixed number of values of possibly different types, without declaring a struct. It is a normal value: it can be stored in a variable or a struct field, passed and returned.

```
(i32, i32) fn divmod(i32 a, i32 b) {
    return (a / b, a % b);
}

q, r := divmod(7, 2);       // take it apart into new variables
_, rest := divmod(9, 4);    // `_` ignores a value
t := divmod(7, 2);          // or keep it whole
println("{0}", t.0);                 // elements are `.0`, `.1`, ...
println("{0}", t);                   // (3, 1)
mut a, b := (1, 2);         // `mut` per name
```

- Type: `(T1, T2, ...)` with at least two elements; value: `(a, b, ...)`. `(x)` is just `x` in parentheses.
- Elements are read and changed like fields: `t.1`, `t.0 = 5` (when `t` is `mut`), `pair.0.1` for nested tuples, `line.from.0` in a struct.
- Taking apart (`a, b := value;`) needs exactly one name per element and creates owned variables.
- `==` / `!=` compare element by element (for numbers, `bool`, strings and tuples of them). `print` shows `(1, 2)`.

**Ownership.** A tuple of copy types (`(i32, bool)`) is a copy type: it is copied and never borrowed. A tuple containing a move type (`(string, i32)`, a struct) is a move type and follows the usual rules:

```
s := own "Eva".copy();
p := own (own s, 20);          // the tuple owns its elements: give `s` away (or `own s.copy()`)
show(p);                       // read borrow – `void fn show((string, i32) p)`
birthday(mut p);               // `void fn birthday(mut (string, i32) p) { p.1++; }`
name, age := own p;            // taking apart needs an owned tuple
own (string, i32) fn person(string n, i32 age) {   // a new tuple is returned with `own`
    return (own n.copy(), age);
}
```

---

## 11. Errors: `Result`

Flint has no exceptions and no null. A function that can fail returns `Result<T, E>`: either `Ok(value)` or `Err(error)`. The value inside can be used **only after the error is handled** – a `Result` is not a `T`, so `i32::parse(s) + 1` is a type error, and a call whose `Result` is thrown away (`i32::parse(s);`) is an error too.

```
own Result<i32, string> fn readAge(string text) {
    age := try i32::parse(text);         // an Err is returned to the caller at once
    if (age < 0) {
        return Err("age cannot be negative");
    }
    return Ok(age);
}
```

There are three ways to handle a `Result`:

| Form | Meaning |
|------|---------|
| `match (r) { Ok(v) => { ... } Err(e) => { ... } }` | handle both cases; both must be present (`_` ignores the value) |
| `try r` | the value of an `Ok`; an `Err` is returned from the current function at once. The function must return `Result<..., E>` with the same error type `E` |
| `r.or(default)` | the value of an `Ok`, otherwise `default` |
| `r.unwrap()`, `r.expect("message")` | the value of an `Ok`; an `Err` stops the program (`panic`, §14.4) – for errors that "cannot happen" |

`r.isOk()` and `r.isErr()` only ask, without using the value.

**Success without a value.** A function that can fail but gives nothing back returns `Result<void, E>` and ends with `return Ok();` (`Ok` without a value). `try f();` and `f().unwrap();` can then be used as statements.

**Why this syntax.** `match` reads like `switch` in C# and `match` in Python, and makes forgetting the error case impossible. `try` (a word, not Rust's `?`) reads naturally to a C#/Python programmer and does not clash with the `? :` operator. `.or(...)` covers the common "use a default" case in one call.

**Rules.**
- `Ok(...)` / `Err(...)` take their type from where they go: a return type, a typed variable (`Result<i32, string> r = own Ok(1);`), a parameter. `r := Ok(1);` is an error (the error type is unknown).
- `Result<T, E>` is a copy type when `T` and `E` are; `Result<i32, string>` is a move type. A function returning it as a new value is therefore written `own Result<i32, string> fn ...`, and keeping a call's result in a variable is marked: `r := own i32::parse(s);`. Inside `match (...)`, `try`, `.or()`, `print` and operators no marker is needed.
- `match`, `try`, `.or()`, `.unwrap()` and `.expect()` **use the `Result` up**: a variable that owns it cannot be used afterwards (`r` is given away, as with `own r`). A borrowed `Result` must be copied first (`own r.copy()`).
- `match` counts like `if` for `return` (a function ends on every path when every arm returns) and for moves (a value given away in one arm may have been given away afterwards). It can also give a value: `n := match (r) { Ok(v) => v, Err(_) => 0 };` (§9.4).
- A `Result` cannot be printed; its fields cannot be accessed.

### 11.1 Missing values: `Option`

Flint has no null. A value that may be missing is an `Option<T>`: either `Some(value)` or `None`. It is a built-in generic enum (section 16.8), `enum Option<T> { Some(T), None }`, so it works like every enum – with a few shortcuts like `Result`:

```
Option<i32> fn find(i32[5] a, i32 x) {
    foreach (i in 0..<a.len) {
        if (a[i] == x) { return Some(i); }
    }
    return None;
}

Option<i32> fn findBoth(i32[5] a, i32 x, i32 y) {
    i := try find(a, x);            // `None` is returned from the function at once
    j := try find(a, y);
    return Some(i + j);
}

match (find(a, 16)) {
    Some(i) => { println("{0}", i); }
    None => { println("not there"); }
}
println("{0}", find(a, 42).or(-1));          // the value, or the default
if (find(a, 8).isSome()) { ... }    // also `isNone()`
```

- `Some(...)` and `None` are written without `Option::` (also in `match`). Their type comes from where they go (a return type, a typed variable, a parameter, the other side of `==`) or from the value: `x := Some(2.5);` is `Option<f64>`, but `x := None;` is an error ("cannot tell what `T` is") – write `Option<i32> x = None;` or `Option<i32>::None`.
- Handling: `match` (both cases, or `_`), `try` (the function must return some `Option<...>`; `try` on a `Result` inside a function returning an `Option` and the other way round are errors), `.or(default)`, `.unwrap()` / `.expect("message")` (`None` stops the program), `.isSome()`, `.isNone()`. Unlike `Result`, an `Option` **can** be printed (`Some(3)`, `None`) and compared with `==` when `T` can.
- `match` **borrows** the `Option` like any enum (§9.4): `Some(s)` reads the value and the `Option` stays usable. `try` and `.or()` use it up, like for `Result`.
- **Copy or move – like `Result`:** `Option<T>` is a copy type when `T` is (`Option<i32>`, `Option<*const u8>`), otherwise a move type: `own Option<string> fn nickname(...)`, `n := own nickname("Robert");`.
- **Instead of a null pointer:** `Option<*mut u8> p = Some(&mut buf[0]);` / `Option<*const u8> q = None;` – the pointer inside can be used only after `match` checks it is there.
- `Option` cannot be redefined and cannot get an `impl` (it already has everything above).

---

## 12. Standard library: conversions

There are no implicit conversions; numbers and text are converted with library functions (built into the compiler for now, later in `std/`). Names of functions and methods are written in **camelCase**.

| Call | Result |
|------|--------|
| `x.toString()` | text of a printable value (`42`, `2.5`, `true`, `Green`, a `Printable` struct); a new `String` (§4.5) |
| `i32::parse(text)` | `Result<i32, string>`; works for every integer type, `f32`, `f64` and `bool` (`u8::parse`, `f64::parse`, `bool::parse`) |
| `string::format(text, values...)` | a new `String` with the values filled in, like C# `string.Format` and Rust's `format!` (section 12.2); `println(text, values...)` prints the same text directly |

```
s := own count.toString();
println("{0}", "Score: " + score.toString());   // or: println("Score: {0}", score)
n := i32::parse(input).or(0);
```

`parse` ignores spaces around the number and accepts a leading `+` / `-`. The error is a `string` (a fixed text, so it needs no heap) that says what went wrong: `the text is not a valid i32`, `the number does not fit into u8`, `a negative number does not fit into u8`. A mismatched type error between numbers and text suggests these functions.

### 12.1 Casts between numbers: `(T)x`

A number is converted to another number type with a C#-style cast: the target type in parentheses in front of the value.

```
x := 7;
half := (f64)x / 2.0;        // 3.5
n := (i32)2.9;               // 2
big := (i64)count * 1000;    // only `count` is cast, then multiplied as i64
avg := (f64)sum / (f64)len;
```

- A cast is a **prefix operator**, like `-x`: it binds tighter than `* / + -`, so `(f64)a / b` casts only `a`. Postfix parts belong to the value: `(f64)p.x` casts `p.x`, `(f64)f(x)` casts the result of the call. To cast a whole expression, put it in parentheses: `(f64)(a / b)`.
- Allowed: between any number types (`i8` ... `u128`, `isize`, `usize`, `f32`, `f64`), to the same type, and from `bool` to an integer type (`true` → 1, `false` → 0).
- Not allowed (compile error with a hint): number → `bool` (write `x != 0`), `bool` → float, anything ↔ `string` (use `x.toString()` / `i32::parse(text)`), casts to or from structs, tuples, `Result`, functions, and to `void`.
- A cast **always succeeds**; lossy conversions follow Rust's `as`:
  - integer → integer keeps the low bits (wraps around): `(u8)300` of a variable holding 300 gives `44`, `(u32)-1` gives `4294967295`, `(i8)(u8)200` gives `-56`; widening keeps the value;
  - float → integer drops the fraction (rounds toward zero) and **saturates** at the type's minimum/maximum: `(i32)-2.9` is `-2`, `(u8)1000.0` is `255`, `(u8)-3.5` is `0`; NaN gives `0`;
  - integer → float gives the nearest representable value; `f64` → `f32` rounds to the nearest `f32`.
- A literal right after a cast takes the target type when it can: `(i64)5000000000` is an `i64` literal, `(f32)0.1` an `f32` literal. Such a literal must fit: `(u8)300` is a compile error ("literal `300` does not fit into `u8`"), like in C#.
- Mixing number types in an operator or assignment is still an error; the message suggests a cast.
- Enums without data convert to and from integers with the same syntax: `(u8)status`, `(Status)n` (section 9.4).

### 12.2 Formatting text: `string::format`

`string::format(text, values...)` builds a new `String` like C#'s `string.Format` (Rust's `format!`): every placeholder `{n}` in the text is replaced by the value number `n` after the text (counted from 0). It is an ordinary library function (`impl Format for string` of `std::heap`; the trait `Format` is in the prelude), a variadic function with a `const string` parameter (§16.9, §5.2); so are `print`, `println`, `eprint`, `eprintln` (`std::console`; the last two write to the standard error, like in Rust) and `out.format` (`impl WriteFormat for Writer` of `std::fmt`). Their check of the text is a `const { }` block in `std/fmt.fl`, and the values are written by plain Flint code; only turning a number into digits and writing to the standard output are provided by the compiler (bodyless `extern` functions of `std::fmt`/`std::console`, usable only in `unsafe`).

```
s := own string::format("{0} is {1} years old. Hello, {0}!", name, age);
println("{0,-8}|{1,7:N0}|{2,8:F2}", it.name, it.count, it.price);   // print, panic and write take the same arguments
```

- **Output: `print` and `println`** (like Rust's `print!` / `println!`). They **always take a format text first**: `println("{0}", x)` writes a value and ends the line, `print("{0}", x)` writes it without a line end, `println("")` only ends the line, `println("Hello")` writes a fixed text. `println(x)` and `println()` are compile errors with a hint to write `println("{0}", x)` / `println("")`. A line from one call is never mixed with the output of other threads (it is written under the lock of the standard output). The text is written as it is: `\n` stays `\n` on Windows too, like in Rust. A `#![noStd]` module has no `print`/`println`.
- **Placeholder** `{index[,width][:format]}`. One value may be used many times and in any order (`"{1}{0}{1}"`). `{{` and `}}` give the characters `{` and `}`.
- **Width** `{0,8}` pads with spaces to 8 characters, aligned right; `{0,-8}` aligned left. A longer text is never cut.
- **Format** (only for numbers; letters as in C#, the number after the letter is optional):

| Format | For | Meaning | Example |
|--------|-----|---------|---------|
| `D`n | integers | at least n digits, zeros in front | `{0:D5}` of 42 → `00042` |
| `X`n / `x`n | integers | hexadecimal, upper/lower case, at least n digits; negative numbers in two's complement of their type | `{0:X}` of 255 → `FF`, of `i8` -1 → `FF` |
| `F`n | numbers | n decimal places (default 2) | `{0:F2}` of 3.14159 → `3.14` |
| `N`n | numbers | like `F`, with thousands separators `,` | `{0:N0}` of 1234567 → `1,234,567` |
| `E`n / `e`n | numbers | scientific, n decimal places (default 6), exponent with sign and 3 digits | `{0:E2}` of 1234.5 → `1.23E+003` |
| `P`n | numbers | multiplied by 100, n decimal places (default 2), then ` %` | `{0:P1}` of 0.256 → `25.6 %` |
| `G` | numbers | the same text as `print` | |

- Without a format, a value is shown exactly like `print` shows it: numbers, `bool`, text, enums, tuples, arrays, slices and `Printable` structs. Functions and `Result` cannot be formatted (compile error, as with `print`).
- **`{0:?}`** writes the value for the programmer, as its trait **`Debug`** says (`std::fmt::Debug`, like Rust's `{:?}`): text in quotes with escapes (`"a\"b"`, `'\n'`), `2.0` for a float without a fraction, `Some("x")`, `Ok(())`, `[1, 2]`, `{"k": 1}`. A type gets it by `#[derive(Debug)]` (§16.10) or `impl Debug for T { void fn debug(this, mut Writer out) { ... } }`. The built-in types and the types of std have it. The width works too (`{0,10:?}`). `{0}` needs `Printable` and `{0:?}` needs `Debug`, checked for each value when compiling. A borrow has no `Debug` of its own (an `impl` for `&T` does not exist yet): write `*r`. `panic` does not know `{0:?}` (yet).
- The fewest digits with an exponent, like Rust's `{:e}`: `x.toExpString()` (trait `ToExpString` of `std::heap` for `f32`/`f64`) gives `1.8446744073709552e19`, `1.5e-7`, `1e0`; plain Flint over `toString()`.
- Rounding of `F`/`N`/`P` is half away from zero, like .NET (`{0:F2}` of 0.125 → `0.13`); the decimal point is always `.` and the separator `,` (culture-independent, like C#'s invariant culture). NaN and infinities give `NaN`, `Infinity`, `-Infinity`.
- **The text must be known when compiling** (like Rust's `format!`): a literal, a `const` or a `const` parameter of the calling function (`void fn log(const string fmt, i32 x) { println(fmt, x); }`, checked for every call of `log`). A text in a variable is a compile error with a hint; to show it, write `println("{0}", text)`.
- **Checked while compiling**: a broken placeholder (`{0`, lone `}`, `{x}`), an unknown format, a placeholder number without a value, and a value that no placeholder uses are compile errors at the call ("a check of `println` that runs when compiling fails: ..."). A format that does not fit the type of the value (`D`/`X` on a float, any format on a `string`/`bool`) is found **while running** (a panic), because the check asks only for the traits `Printable` and `Debug`.
- The result is a new `String`, so it is kept with `own` (like `x.toString()`); the values are only read. `println(text, values...)`, `panic(text, values...)` and `out.format(text, values...)` (§16.7) format the same way without making a `String`, so they also work with `--no-heap`.
- `panic(text, values...)` is still built into the compiler (a library `panic` needs a "never returns" result type, not in Flint yet).
- **`#[trackCaller]`** before a function or method (Rust's `#[track_caller]`): when the program stops inside it (`panic`, a bad index, overflow...), the message shows the place that **called** it, not the line inside. Through more such functions it is the first caller without the attribute. On a method of a trait it holds for every `impl`. A function used as a value reports its own place, like in Rust.

```
#[trackCaller]
i32 fn half(i32 x) {
    if (x % 2 != 0) { panic("{0} is odd", x); }     // the error shows the line with `half(3)`
    return x / 2;
}
```
- Not supported (yet): custom formats like `"0.00"` or `"#,##0"`, `C` (currency), `R`, `G` with a number, culture-specific output, and string interpolation `$"..."`.

---

## 13. Statements and control flow

- Every statement ends with `;`. Blocks use `{ }`.
- A block can also stand alone as a statement: `{ ... }`. Its variables exist only inside it and are cleaned up (their `Drop` runs) at its `}`, also when leaving it with `return`, `break` or `continue`. Use it to end a value earlier, e.g. to unlock a `Mutex` (§17.8):

```
{
    mut g := own COUNT.lock().unwrap();
    *g += 1;
}                  // g ends here: unlocked
```
- `using (declaration) { ... }` is the same block with its variable written in the header, which reads better. The header is one declaration like a local one (`mut g := own DATA.lock().unwrap()`, `f := own File::open(...)`, `mut p := mut player`, `P t = ...`); the variable exists only inside and ends at `}` (an owned value is cleaned up, a borrow ends). Inside, members of that variable can be written with a leading dot: `.x = 10;`, `.hp++;`, `.heal(5);`, `println("{0}", .sum());`. The dot is required (a plain `x` is still a local variable, unlike `with` in Pascal/JavaScript) and always means the innermost `using`; outer ones are reached by their names. A `using` without a name (`using (DATA.lock())`) or a leading `.` outside `using` is a compile error.

```
using (mut d := own DATA.lock().unwrap()) {   // locked until }
    .push(x);
}
using (mut p := mut player) {        // just a shortcut, nothing is cleaned up
    .x = 10;
    .y = 20;
    .heal(5);
}
```
- `if`, `while`, `do ... while` and `for` always require **both** `( )` around the condition (header) **and** `{ }` around the body. A condition must be `bool`.

```
if (x > 0) {
    ...
} else if (x == 0) {
    ...
} else {
    ...
}

while (i < 10) {
    i++;
}
```

### 13.1 Loops

Loops work like in C#:

```
while (n > 0) {              // condition checked before every round
    n--;
}

do {                         // the body runs at least once; note the `;`
    tries++;
} while (tries < 3);

for (mut i := 0; i < 10; i++) {
    if (i % 2 == 0) {
        continue;            // the rest of this round is skipped, `i++` still runs
    }
    if (i > 7) {
        break;               // leaves the innermost loop
    }
    println("{0}", i);
}

for (mut lo := 0, mut hi := 9; lo < hi; lo++, hi--) { ... }   // several parts with `,`
for (i = 0; i < n; i++) { ... }                               // an existing `mut` variable
for (;;) { ... }                                              // endless, until `break` / `return`
```

- `for (start; condition; step)`: `start` is run once, the `condition` before every round, the `step` after every round (also after `continue`). Each part may be empty; an empty condition means `true`.
- `start` holds declarations (`mut i := 0`, `mut i32 i = 0`) or assignments; `start` and `step` may hold several of them separated by `,`. `step` holds assignments, `x += v`, `i++` or calls.
- A variable declared in `start` exists **only in the loop**, so the next loop can declare `i` again.
- Variables are immutable by default here too: a loop variable that changes is written `mut i := 0`. Without `mut` the compiler says so and shows the fix.
- `break;` leaves the innermost loop, `continue;` goes on with its next round. Outside a loop (also inside a lambda that is in a loop) they are an error. Labels (`break outer`) are not supported.
- `while (true)` and `for (;;)` without `break` never end on their own: a function that must return a value may end with such a loop (it returns from inside).
- Ownership and borrows work across rounds:
  - Giving a value away with `own` inside a loop is an error, unless the loop surely ends right after it (`take(own name); break;`), because the next round would use it again. After the loop the value is treated as possibly given away.
  - A borrow held by a variable declared in the body (or in the `for` header) ends with the round (or with the loop); it never leaves the loop.
  - A borrow kept in an outer variable stays active in the next round, and the checker checks the loop as if it ran again.
- `foreach` goes through arrays, slices and ranges (§13.2).

### 13.2 `foreach`

```
foreach (x in a) { total += x; }          // an array or a slice: x is each element
foreach (mut x in a) { x *= 2; }          // x changes the element itself (a needs `mut`)
foreach (p in team[1..$]) { println("{0}", p.name); }
foreach (i in 1..10) { ... }              // numbers 1 to 10
foreach (i in 0..<a.len) { ... }       // 0 to a.len - 1
foreach (x in list) { ... }               // a struct with `Sliceable`, e.g. `List<T, N>`
foreach (c in colors) { ... }             // a struct with `Iterable`, e.g. `Set<E>`
foreach (e in fs::readDir(".").unwrap()) { ... }   // an `Iterator`
foreach (x in mut it) { ... }             // an `Iterator` kept in a variable, borrowed
```

- `foreach` goes through arrays, slices, ranges and values whose type has the trait `Sliceable` (its `slice()`, also with `mut`), `Iterable` (what its `iter()` returns, only for reading) or `Iterator` – §16.7.
- **Iterators (like Rust).** A value with `Iterator` gives its items one by one: `foreach (x in it)` is the same as `{ mut __it := own it; while (true) { match (__it.next()) { Some(x) => { ... } None => { break; } } } }`. The iterator is taken (`own`; a new value, e.g. a call, needs nothing), or borrowed with `foreach (x in mut it)`, so it can go on after `break`. `Iterable::iter()` may return an iterator too (like Rust's `IntoIterator`). `foreach (mut x in it)` is an error (an iterator gives values, not places).

- Elements of copy types are copied into `x` (taken when the loop starts); other elements are borrowed for reading. `foreach (mut x in a)` borrows every element for changing: `x = v`, `x += v`, `x.field = v` change the array.
- The array is borrowed while `x` is used, as with any borrow: changing `a` inside the body is an error until the last use of `x` in that round.
- In `foreach (i in lo..hi)` both ends are integers of the same type, computed once; `i` cannot be changed. If `hi < lo` the body does not run.
- `break` and `continue` work as in other loops.

---

## 14. Expressions and operators

### 14.1 Precedence (highest first)

| Operators | Notes |
|-----------|-------|
| `f(x)`, `.`, `t.0`, `a[i]`, `a[lo..hi]`, `x++`, `x--` | calls, fields, tuple elements, indexes, slices, postfix |
| `-x`, `!x`, `(T)x`, `++x`, `--x`, `mut x`, `own x`, `try x`, `&x`, `&mut x`, `*p`, `(*mut u32)a` | prefix (`(T)x` is a cast, §12.1; pointers §15) |
| `* / %` | |
| `+ -` | `+` also joins texts (the result is a new `String`) |
| `<< >>` | shifts (§14.5) |
| `&` | bitwise AND |
| `^` | bitwise XOR |
| `\|` | bitwise OR |
| `< > <= >=` | numbers and strings |
| `== !=` | not for functions and structs |
| `&&` | short-circuit |
| `\|\|` | short-circuit |
| `c ? a : b` | lowest, right-associative |

`mut x` and `own x` (also `own f(...)`, `mut f(...)`) are only allowed where a value is passed or stored (arguments, the right side of `:=` / `=`, struct fields; not after `return`).

### 14.2 Ternary operator

`x := a > 5 ? 1 : 0;` – the condition must be `bool`, both branches must have the same type, only the chosen branch is evaluated.

### 14.3 Compound assignment and `++` / `--`

```
total += 5;   p.x -= 1;   text += "!";
a := i++;     // returns the old value
b := ++i;     // returns the new value
```

- `x op= v` means `x = x op v`.
- `++` / `--` work on integer places (`i`, `p.x`) that can be changed, including `mut` parameters (`x++` changes the caller's variable).

### 14.4 Evaluation and run-time errors

- Expressions are evaluated **left to right**: `i++ + i` with `i = 7` gives `15`.
- An index or a slice outside an array stops the program with an error message (§4.4).
- Integer overflow and division by zero stop the program with an error message. **[OPEN]** whether release builds should wrap instead.
- **Arithmetic that does not stop** (methods like Rust's, for every integer type, written as traits in `std::core`; a type of yours can have them too). `+`, `-`, `*` stay as they are:

| Methods | When the result does not fit | Traits |
|---|---|---|
| `wrappingAdd(b)`, `wrappingSub(b)`, `wrappingMul(b)` | it wraps around: 200 + 100 as `u8` is 44 | `WrappingAdd`… |
| `checkedAdd(b)`, `checkedSub(b)`, `checkedMul(b)` → `Option` | `None` | `CheckedAdd`… |
| `saturatingAdd(b)`, `saturatingSub(b)`, `saturatingMul(b)` | it stays at the smallest / largest value of the type | `SaturatingAdd`… |
| `overflowingAdd(b)`, `overflowingSub(b)`, `overflowingMul(b)` → `(T, bool)` | the wrapped value and `true` | `OverflowingAdd`… |

  They are `const fn`, so they work in `const` and `static` values too: `const u8 TOP = LIMIT.saturatingAdd(10);`. Any `impl` of a trait may mark its methods so (`impl Twice for i32 { const i32 fn twice(this) { ... } }`); they can then be called in a `const fn` on a value whose type is known, not through a type parameter. (Difference from Rust: there a method of a trait cannot be `const` yet, and these are methods of the numbers themselves.)
- `panic("message")` stops the program (in a thread: only that thread, §17.9) on purpose with `panic: message` (exit code 1); with more arguments the message is formatted like `print` (`panic("bad index {0}", i)`), like Rust's `panic!`. It is for situations that are a mistake in the program (an index that cannot be right), not for expected errors – those are a `Result`. Code after `panic` does not run, so a function may end with it instead of `return`. `.unwrap()` and `.expect("message")` on a `Result` or `Option` (§11) panic when there is no value.
- **A panic cleans up** (like Rust's unwinding). Every run-time error (a bad index, an overflow, `unwrap()`...) is a panic. It leaves the functions one by one and cleans up what they own (`Drop` runs, also for the finished parts of a value that was being made), then the thread ends; in `main` the program ends with exit code 1. A second panic while a `drop` of this cleaning up leaves its method ends the whole program at once, also a panic that would leave an `extern "C"` function written in Flint. Programs with `#![noStd]` do not clean up: there the `#[panicHandler]` is called (§18.5).
- **`std::panic`**: `panic::catchUnwind(f)` calls the closure `f` and gives `Result<T, PanicError>`: `Ok` with its result, or `Err` when it panicked; `e.message()` is the text of the panic. The message is still written to the error output. As in Rust it is not for expected errors but for places that must go on (a server that handles many requests). Difference from Rust: there is no trait `UnwindSafe`; the closure may change variables around it, and after a panic they may be half changed.

```
use std::panic;

r := own panic::catchUnwind(i32 fn() => parse(text));
match (r) {
    Ok(n) => { println("{0}", n); }
    Err(e) => { println("failed: {0}", e.message()); }
}
```

- **`assert`, `assertEq`, `assertNe`** (Rust's `assert!`, `assert_eq!`, `assert_ne!`) panic when what they check does not hold, and show the place of the call. They are visible everywhere without `use`, also in a `#![noStd]` module:

```
assert(hp > 0);                          // panic: assertion failed
assert(hp > 0, "hp is", hp);             // panic: hp is -5
assertEq(damage(3), 12);                 // shows both values: left and right
assertEq(damage(3), 12, "round", n);     // and a text with them
assertNe(id, 0);
```

  The values after the condition are the message: they are written one after another with a space between them (no `{0}`; a difference from Rust, where `assert!` is a macro with a format text). They are ordinary variadic functions with `#[trackCaller]` in `std/core.fl`, so anyone can write one. The types compared need `Equatable` and `Debug` (`#[derive(Equatable, Debug)]` is enough, in Rust `PartialEq` and `Debug`) and are shown like `{0:?}`, so text is in quotes. A `Result` cannot be compared yet (use `match`); for a borrow `&T` write `*a`.
- A value without a type of its own gets it in such a function from the bound `where T : Equatable<U>`: `assertEq(s.len(), 3)` takes `3` as a `usize`, `assertEq(o, None)` knows the type of `None`, `assertEq(list, [1, 2])` lends the array as a slice. This holds for every generic function with a trait that has a type parameter, not only for `assertEq`.

### 14.5 Bit operators

| Operator | Meaning |
|---|---|
| `a & b`, `a \| b`, `a ^ b` | AND, OR, XOR of integers of the same type; also on `bool` (both sides are evaluated, unlike `&&` / `\|\|`) |
| `!a` | every bit flipped for an integer, logical not for `bool` (like Rust; Flint has no `~`) |
| `a << n`, `a >> n` | shift by `n` places; `n` may be any integer type, the result has the type of `a`. `>>` of a signed number keeps the sign (arithmetic shift), of an unsigned one fills with zeros. Bits moved out are lost. `n` outside `0` to bits − 1 stops the program (like Rust) |
| `&=`, `\|=`, `^=`, `<<=`, `>>=` | compound assignment, like `+=` |

Like Rust (and unlike C, C#, Java), the bit operators bind tighter than comparisons: `x & 1 == 0` means `(x & 1) == 0`. `<<` / `>>` are two `<` / `>` written together, so `List<List<i32>>` still closes two type argument lists. Number literals can be written `0xFF`, `0b1010`, `0o17`. For other types the compound forms go through the traits `BitAndAssign`, `BitOrAssign`, `BitXorAssign`, `ShlAssign`, `ShrAssign` (§16.7); `Atomic` has the first three (`FLAGS |= 4` is one atomic operation).

---

## 15. Raw pointers and `unsafe`

A pointer holds the address of a value. It is meant for low-level code (buffers, hardware registers, calling C later), not for everyday sharing – that is what borrowing (section 7) is for. **Pointers are not borrows**: the borrow checker does not follow them, so the compiler cannot prove that a pointer still points to a live value. That is why reading or writing through a pointer is allowed only inside `unsafe { ... }`.

```
mut x := 5;
*const i32 r = &x;         // address, read only – allowed anywhere
*mut i32 w = &mut x;       // address, data may be written through it (x must be `mut`)
unsafe {
    *w = 10;               // write through the pointer
    println("{0}", *r);             // read through the pointer: 10
}
```

### 15.1 Types and addresses

- A pointer type is written **in front** of the type it points to and is **read left to right**, like in Rust, Go or Zig: `*const T` is a pointer through which data is only read, `*mut T` one through which it may be written. The `*` and the `const` / `mut` behind it belong together and are written without a space.
- The type is written the same way **everywhere**: in a variable, a parameter, a return type, a struct field, an array element, a type argument and a cast.
- Whether the pointer itself may change (point elsewhere) is not part of the type. As for every other variable, `mut` in front of the declaration says it: `mut *const i32 p`. Without it the variable cannot point elsewhere, and nothing extra is written; its value does not have to be known when compiling (`*const i32 p = f();`).
- A `const` that stands alone is always the keyword of a constant or a `const fn` (§5.3): `const *const u8 P = ...;` is a constant whose type is `*const u8`, `const *const T fn null<T>()` is a `const fn` that returns `*const T`.
- Examples: `*const i32`, `*mut u8`, `*mut *const i32` (a pointer to a pointer variable), `*const i32[4]` (a pointer to an array: the `*` applies to everything on its right), `(*mut i32)[4]` (an array of 4 pointers – the parentheses are needed).
- For a Rust programmer: `let mut pp: *mut *mut i32` is `mut *mut *mut i32 pp`. For a C programmer: `const int *const p` is `*const i32 p`, read in the other direction.
- Where a raw pointer is expected (`*const i32 p = &x;`, a parameter, a field, a cast `(*mut T)&mut x`), `&x` takes the address of a variable, a field or an array element. Everywhere else it makes a borrow (§7.5); `&raw const x` / `&raw mut x` always makes a pointer (§15.8). Examples: `&x`, `&p.pos`, `&a[i]`, `&m[1][0]`, `&s[0]` (an element of a slice). Taking an address is **safe** and allowed anywhere.
- Taking an address uses the variable, so it must respect active borrows, like in Rust: `&x` is an error while `x` is lent for changing, `&mut x` while `x` is lent at all, if that borrow is still used later. Separate fields do not meet (§7.7); an element counts as any element of its array. The pointer itself is not tracked after it is made: `p := &raw mut x; m := mut x;` is allowed.
- An address needs something stored in a variable, unlike a borrow (§7.5): with a pointer on the left or `&raw`, `&f()` or `&(1 + 2)` is a compile error ("store the value in a variable first"). A `const` has no address.
- A pointer is a simple value: it is copied (`q := p`), can be stored in variables, fields, arrays and tuples, compared with `==` / `!=`, but not printed.
- There is no `null`. A pointer variable needs a starting value like every variable; a pointer that may be missing is an `Option<*mut u8>` (§11.1).
- The old forms are compile errors whose help shows the new one: a qualifier in front of the `*` (`const* mut i32 p`, `mut* mut i32 p`), a space after the `*` (`* const i32`) and the `*` behind the type (`i32*`, `i32* mut`, `mut u8* p`). A pointer type without `const` / `mut` behind the `*` is an error too.

### 15.2 What may change: `mut` in front and `*mut`

| Declaration | Write `*p = ...` | Point elsewhere `p = ...` |
|-------------|------------------|---------------------------|
| `*const i32 p = &x;` | no | no |
| `mut *const i32 p = &x;` | no | yes |
| `*mut i32 p = &mut x;` | yes | no |
| `mut *mut i32 p = &mut x;` | yes | yes |

- `mut` in front means the same as for every other variable (`mut i32 x`); the `const` / `mut` behind the `*` is about the data.
- **The type decides.** `*const i32 p = &mut x;` is a read-only pointer (a writable one may always be used where a read-only one is expected). `*mut i32 q = &x;` is an error: `&x` only reads ("this pointer is read-only, but data must be written through it here").
- Without a type `p := &x;` is a borrow `&i32` (§7.5). A pointer without writing its type is `p := &raw const x;` (`*const i32`) or `mut q := &raw mut x;` (`mut *mut i32`). A borrow turns into a pointer where one is expected: `*const i32 p = r;`.
- `&mut x` needs a variable that can be changed (a `mut` local, a `mut` global, a `mut` parameter, a `mut` borrow).
- The levels must match exactly: a `mut *const u8` variable cannot be passed where `*mut *mut u8` is expected, otherwise a read-only pointer could be turned into a writable one. Only the outermost level may drop rights (`*mut i32` where `*const i32` is expected).

Parameters, struct fields and return types use the same types:

```
void fn fill(*mut u8 buf, i32 n, u8 v) { ... }    // writes the data
i32 fn sum(*const i32 values, i32 n) { ... }      // only reads
usize fn len(mut *const u8 p) { ... p++; ... }    // moves its own copy
void fn take(&mut *mut u8 out) { *out = ...; }    // changes the caller's pointer
struct Buffer { *mut u8 data; i32 length; }
*mut u8 fn first(mut u8[] s) { return &mut s[0]; }
```

- A pointer is passed as it is: `fill(&mut data[0], 4, 7);`. Passing `&data[0]` to `*mut u8 buf` is an error; passing `&mut x` to a read-only `*const i32 p` is fine.
- A **parameter without `mut` cannot be pointed elsewhere** (`buf = buf + 1;` and `buf++` are errors), like any other parameter.
- **`mut` in front of a pointer parameter** (`mut *const u8 p`) belongs to the variable of the function, as in Rust (`mut p: *const u8`): `p++` and `p = ...` move the function's own copy and the caller sees nothing of it. It is called like without `mut`: `len(p)`. The same holds in front of a borrow (`mut &Player best`).
- **To change the caller's pointer** the parameter borrows it: `&mut *mut u8 out`, called with `take(&mut slot)`; `*out = ...` changes `slot`.
- Storing the address of a local variable there (`*out = &mut x;`) is a compile error: the caller would get the address of a variable that no longer exists when the function returns.
- `own` in front of a pointer type is an error (a pointer never owns what it points to), and so is `mut` in front of a returned pointer (it is a copy) or of a field.
- Whether a field or an element may be pointed elsewhere follows the variable that holds it, as in Rust: `mut s := S { p = &a }; s.p = &b;` (an error when `s` is not `mut`), `mut (*const i32)[2] ps = ...; ps[1] = &b;`.

### 15.3 Using pointers: `*` and `unsafe`

- `*p` reads the value, `*p = v;` writes it, also `*p += 1;`, `(*p)++`, `++(*p)`.
- Fields and elements through a pointer: `(*p).x`, `(*p).x = 5;`, `(*row)[2]`, `(*p).len`; methods: `(*p).sum()`, `(*p).bump()` (a `mut this` method needs a writable pointer).
- `*` outside of `unsafe { ... }` is a compile error. `unsafe` is also needed to read or change a `static mut` (§5.3). An `unsafe` block is an ordinary block (with its own variables); it can be nested in any statement.
- A value of a move type behind a pointer (a `String`, a plain struct) can be read where it is used (`println("{0}", *p)`, `(*p).name.len()`), but not given away (`t := own *p;` is an error, `t := own (*p).copy();` makes your own copy). It can be **borrowed only inside `unsafe`** (`t := *p;`, `return (*this.inner).name;`, `return (*(*mut M)this.m).value;`), like a reference made from a raw pointer in Rust: the borrow counts as a borrow of the variable the pointer comes from (`p`, or `this` in `(*this.inner).name`), so a method may return it as a borrow of `this`. The compiler cannot check that the pointer is still valid; that is what `unsafe` promises.
- **A slice from a pointer**: `p[a..<b]` (also `p[a..b]`) in `unsafe` gives the values from `a` on as a `T[]` (`mut p[a..<b]` a `mut T[]`), like Rust's `slice::from_raw_parts`. Nothing checks how many values there are.
- **How long such a borrow lives.** Without a lifetime in the header of the function it is a borrow of the variable the pointer comes from (`return this.data[0..<this.n];` borrows `this`). With a lifetime written in the header (`&'static u8[] fn rom()`, `&'a T[] fn f(&'a List<T> list, *const T p)`) that one holds, and the author guarantees that it is true, like in Rust. When there is no variable to borrow from, the lifetime must be written.
- **`unsafe fn`** (also methods, `unsafe` methods of traits and `unsafe extern "C"` functions with a body): a function that asks its caller for something the compiler cannot check. It can be called only inside `unsafe { }`. Its body is ordinary code: what is unsafe in it needs its own `unsafe { }` (like Rust 2024). It cannot be used as a value. An `impl` may be `unsafe` only where the trait is.
- `*x` on something that is not a pointer is an error ("a borrowed value is used directly"), except on a type with `impl Deref` (`Box`, the guard of a `Mutex`): there `*b` is safe and needs no `unsafe` (§16.7).

### 15.4 Pointer arithmetic

- `p + n` and `p - n` (n of any integer type) point n **elements** further or back; `p++`, `p--`, `p += n` work on a pointer variable declared with `mut` in front (`mut *mut u8 p = ...`, `mut p := ...`). The kind (read-only / writable) stays.
- `n + p`, `p - q` (the distance of two pointers) and `<` / `>` on pointers are not supported (yet).

### 15.5 Fixed addresses

`(*const u32)0x40021000` turns an integer address into a pointer (for hardware registers). `(*const u32)addr` is read-only, `(*mut u32)addr` is writable.

```
const *mut u32 GPIOA_ODR = (*mut u32)0x4001080C;   // a global holding a register address
```

### 15.5a Casts of pointers

Like Rust's `as`, a pointer can be cast to another pointer type and to a number:

```
mut u32 x = 0x01020304;
*const u32 p = &x;
*const u8 b = (*const u8)p;         // the same address, read as bytes
usize a = (usize)p;                  // the address as a number
v := (*mut void)&mut x;             // e.g. for C code that takes `void*`
unsafe {
    println("{0}", *b);                       // 4 on a little-endian machine
    *mut u32 m = (*mut u32)p;       // const -> mut: only inside `unsafe`
}
```

- `(*const T)p`, `(*mut T)p` – another type pointed to (any type, also `void`); the address stays. Reading through it is in `unsafe` as always; reading a value as another type than the one stored is the programmer's responsibility (as in Rust).
- Dropping rights (`mut` → `const`) is always allowed. **Adding `mut` at any level** (`(*mut i32)p` of a `*const i32`, `(*const *mut i32)pp`) makes read-only data writable, so it is allowed **only inside `unsafe`** (Rust allows it anywhere), and **only for data inside a type with `InnerMut`** (§16.7): the pointer is made from a place that passes through such a value (`(*mut T)&this.value` in a method of the type, `(*mut M)this.mutex` where `M` has it), or points to such a value. Other read-only data never becomes writable, also not in `unsafe` (in Rust writing it is undefined behaviour). Outside `unsafe` and for other data it is an error with a hint.
- `(usize)p` (any integer type) gives the address; with a smaller type it is cut like other integer casts. An integer becomes a pointer as in 15.5. A pointer cannot be cast to a float or `bool`.
- In the interpreter (no real memory): a cast pointer can be stored, compared and cast back to the real type; reading a number (or `char`, `bool`) as another of the same size gives the same bits as in a compiled program (`*(*const char)&n`; a `char` or `bool` that is not valid stops with a runtime error), reading other values or moving the pointer as another type, and `(usize)` of a pointer to a variable, stop with a runtime error (they work in a compiled program). Pointers made from numbers keep their number.

### 15.6 Limits of the interpreter

The interpreter has no real memory, so a pointer remembers a variable and the place inside it. This works for addresses of variables, struct fields and array elements, including arithmetic inside one array. The following stop the program with a **runtime error** (in a compiled program they would be undefined behaviour):

- using a pointer to a variable that no longer exists (the function returned, the block ended) – "dangling pointer";
- moving a pointer outside its array (`*(p + 3)` on an array of 3) or moving a pointer to a single variable at all (`*(&raw const x + 1)`);
- using a fixed address with `*` (`(*const u32)0x40021000` can be stored, moved and compared, but not read or written);
- reading room that has no value (`MaybeUninit`, §15.7), and reading a field of a union as another type, except numbers of the same size (§9.6).

### 15.7 Storage without values: `MaybeUninit`

Collections like `List<T, N>` (§17.6) need room for values before they have them. `MaybeUninit<T>` of `std::mem` is such room, `ManuallyDrop<T>` is a value that is not cleaned up by itself. Both are plain Flint made from a `union` (§9.6) and the trait `NoDrop` (§16.7), like in Rust:

```
use std::mem::MaybeUninit;
use std::ptr;

mut slot := own MaybeUninit<String>::uninit();   // empty
slot.write(own String::from("Jan"));
unsafe { name := own slot.assumeInit(); }        // you vouch that a value is there

struct Stack<T, usize N> { MaybeUninit<T[N]> items; usize count; }   // room for N values
impl<T, usize N> Stack<T, N> {
    void fn push(mut this, own T value) {
        if (this.count == N) { panic("full"); }
        unsafe { ptr::write((*mut T)this.items.mutPtr() + this.count, own value); }
        this.count++;
    }
}
impl<T, usize N> Drop for Stack<T, N> {
    void fn drop(mut this) { unsafe { ptr::dropInPlace((*mut T)this.items.mutPtr(), this.count); } }
}
```

| `MaybeUninit<T>` | Meaning |
|---|---|
| `uninit()`, `new(own v)` | empty room (also in a `static`), room with a value |
| `slot.write(own v)` | puts a value there; an older one is not cleaned up |
| `slot.ptr()`, `slot.mutPtr()` | the address of the room; for `MaybeUninit<T[N]>` `(*mut T)slot.mutPtr()` points to the first value |
| `slot.assumeInit()`, `assumeInitRef()`, `assumeInitMut()`, `assumeInitDrop()` | `unsafe`: takes the value out, lends it, lends it for changing, cleans it up |

| `ManuallyDrop<T>` | Meaning |
|---|---|
| `ManuallyDrop::new(own v)` | the value, not cleaned up when it ends; used directly (`m.name`, `*m`) |
| `ManuallyDrop::intoInner(own m)` | the value back, cleaned up as usual |
| `ManuallyDrop::dropInner(mut m)` | `unsafe`: cleans it up now |

- Neither ever cleans its value up by itself; whoever has it keeps track (`Stack` above with `count`).
- Reading room without a value is undefined behavior. The interpreter stops with "this place has no value yet".
- There is no `undefined` any more, and `own a[i]` is an error also inside `unsafe` (both were in the language until 2026-12): use `MaybeUninit`, `ptr::read` or `mem::replace(mut a[i], own v)`. The word `undefined` stays reserved, for an error with this hint.

---

### 15.8 `&raw const` / `&raw mut` and `#[packed]` structs

`&raw const x` gives `*const T`, `&raw mut x` gives `*mut T`, like in Rust. The same rules about borrows, starting values, moves and `mut` apply as for `&x` / `&mut x` (§15.1). They differ in four things:

- **It is always a pointer**, also where no pointer type is written: `p := &raw mut x;`.
- **`static mut`**: `&raw mut C` may be written outside `unsafe` too (only the address is taken, nothing is read). `&C` / `&mut C` is always an error, also for fields and elements.
- **Behind a pointer**: `&raw const *p` needs no `unsafe`; `&raw const (*p).field` does.
- **Packed structs**: only `&raw` may give the address of a field that may be unaligned.

`raw` is not a keyword: `&raw` is still a borrow of a variable `raw`.

`#[packed]` before a struct (Rust's `#[repr(packed)]`) leaves out the unused bytes between the fields, e.g. for the header of a file or a network packet:

```
#[packed]
copy struct Header { u8 kind; u32 size; }      // 5 bytes, 8 without #[packed]

void fn main() {
    mut h := Header { kind = 1, size = 70000 };
    h.size += 1;                               // reading and writing the value works directly
    p := &raw mut h.size;                      // &mut h.size would be an error
    unsafe { p.writeUnaligned(p.readUnaligned() + 1); }
    println("{0}", h.size);                    // 70002
}
```

- A field whose type needs alignment cannot be borrowed (`r := h.inner`, `mut h.size`, a slice, a method with `this` on a struct), nor can `&` / `&mut` be taken of it: a compile error. Fields of type `u8`, `i8`, `bool`, arrays of them and other packed structs need no alignment, so everything works there.
- `p.readUnaligned()` / `p.writeUnaligned(v)` reads and writes through a pointer with any address (Rust's `read_unaligned` / `write_unaligned`), also into a buffer of bytes. Only inside `unsafe`, for every type. Like `ptr::read` / `ptr::write` it is a bitwise copy and nothing is cleaned up: for a type that is not copied (`s := own p.readUnaligned();`, `p.writeUnaligned(own s);`) only one of the two copies may be used afterwards. A plain `*p` at an unaligned address is undefined behavior.
- A field that owns memory is moved to an aligned place before it is cleaned up, like in Rust.
- `#[packed]` works together with `copy`, type parameters and `extern "C"` (`#[packed] extern "C" struct` = a `packed` struct in C).

### 15.9 `#[align(N)]`

`#[align(64)]` before a struct or an enum (Rust's `#[repr(align(64))]`): its values lie at addresses that are multiples of 64, everywhere: in variables, arrays, fields, statics and on the heap. `N` is a power of two up to 2^29. It only ever makes the alignment bigger, and the size grows to a multiple of `N`. Together with `#[packed]`, or for a field inside a `#[packed]` struct, it is an error. 32-bit ARM does not support `#[align(16)]` yet (an error of `flint build`).

### 15.10 Memory by hand: `std::alloc`

What the collections of `std::heap` are made of; any program can write its own the same way. All of it works in the interpreter too, which also reports memory freed twice, freed with a wrong count, or never freed.

| Function | Meaning |
|---|---|
| `alloc::alloc<T>(count)` → `*mut T` | room for `count` values, without values yet; null (`p.isNull()`) when the heap is full |
| `alloc::realloc(p, oldCount, newCount)` → `*mut T` | more or less room, the values move along; null when the heap is full, then `p` stays valid |
| `alloc::dealloc(p, count)` | gives the memory back; the values in it are not cleaned up |
| `ptr::read(p)`, `ptr::write(p, own v)` | a value out of a place / into a place, bit by bit (§18.2) |
| `ptr::copy(from, to, count)` | `count` values bit by bit; the places may overlap |
| `ptr::dropInPlace(p, count)` | cleans up `count` values where they lie |
| `mem::forget(own x)` | gives a value up without cleaning it up (safe, no `unsafe` needed) |

All but `mem::forget` are `unsafe fn`. The size and the alignment come from the type `T` (Rust passes a `Layout`; `alloc<T>(n)` is its `Layout::array::<T>(n)`). With `--no-heap` and `#![noStd]` `std::alloc` cannot be used.

```
use std::alloc;
use std::ptr;

struct Vec<T> { *mut T data; usize count; usize cap; }

impl<T> Vec<T> {
    own Vec<T> fn new() { return Vec { data = ptr::nullMut(), count = 0, cap = 0 }; }

    void fn push(mut this, own T value) {
        if (this.count == this.cap) {
            cap := this.cap == 0 ? 4 : this.cap * 2;
            unsafe {
                p := this.cap == 0 ? alloc::alloc<T>(cap) : alloc::realloc(this.data, this.cap, cap);
                if (p.isNull()) { panic("out of memory"); }
                this.data = p;
            }
            this.cap = cap;
        }
        unsafe { ptr::write(this.data + this.count, own value); }
        this.count += 1;
    }

    T[] fn all(this) { unsafe { return this.data[0..<this.count]; } }
}

impl<T> Drop for Vec<T> {
    void fn drop(mut this) {
        if (this.cap == 0) { return; }
        unsafe {
            ptr::dropInPlace(this.data, this.count);
            alloc::dealloc(this.data, this.cap);
        }
    }
}
```

## 16. Generics and traits

Generic code is written once for many types. Flint follows Rust: a generic function or struct is **checked once, where it is written**, using only what its constraints allow; a mistake in it is reported at the definition, not at some use. Every use behaves as if the code had been **compiled separately for its types** (monomorphization): no boxing, no hidden heap, no run-time type checks. (The current tree-walking interpreter runs the single checked body and behaves exactly like such a copy.)

### 16.1 Generic functions

```
own T fn max<T>(own T a, own T b) where T : Comparable {
    return a > b ? a : b;
}

println("{0}", max(3, 7));          // T = i32, found from the arguments
println("{0}", max("a", "b"));      // T = string
println("{0}", max<f64>(1.5, 2.0)); // T written out
```

- Type parameters are written in `<...>` right after the name. Usual names are single capitals (`T`, `K`, `V`); they cannot be names of types or traits.
- **Type arguments are found** from the arguments of the call (values that are not bare literals decide first: `max(x, 1)` with a `u8` x gives `T = u8`), and then from the expected type (`i32[4] a = fill(0);`). When they cannot be found, write them: `max<i32>(...)`. Only names of generic functions and structs take `<...>` in expressions, so `a < b` stays a comparison. A method or a function of a type takes them after its name: `wire.next<Move>()`, `Wire::read<Move>(data)`, `List<i32>::make<f64>(x)` (Rust's `next::<Move>()`); all of the function's own type parameters are written, in their order. There `<...>` must be followed by `(`: `p.x < n` is a comparison. Where both would be possible, as in `f(p.next < b, c > (d))` when some function `next<...>` exists, it is a call with type arguments; parentheses `(p.next < b)` make it a comparison.
- A generic function cannot be used as a value (`f := max;` is an error).

### 16.2 Constraints: `where`

What a type parameter can do is given **only** by its constraints, written C#-style after the header: one `where` per parameter, traits separated by commas.

```
string fn describe<K, V>(K key, V value)
    where K : Comparable, Printable
    where V : Printable
{ ... }

struct Sorted<T, usize N> where T : Comparable { T[N] items; usize count; }
```

Without constraints a `T` value can only be passed on, borrowed and moved (`own`). Using `.copy()` (`Clone`), `<`, `==`, `print` or a method needs the trait: `own T fn max<T>(own T a, own T b) { return a > b ? a : b; }` is an error *"operator `>` cannot be used with `T`"* with the hint `add where T : Comparable`. A call whose type lacks a trait is reported at the call: *"`Point` does not have the trait `Comparable`, which `T` of `max` needs"*.

**`'static`** in the list says that the value borrows nothing that may end before the program does: it owns everything it has, or borrows only from a `static` or a literal. It is for functions that keep a value longer than the call lasts, like `thread::spawn`: `void fn later<F>(own F f) where F : void FnOnce(), Send, 'static`. A closure that borrows a local variable does not fit; the error names the variable and suggests `move`. As in Rust it is written like a trait, but it is not one. For now only functions and methods may ask for it, not `struct`, `enum` and `impl`.

### 16.3 Ownership in generic code

`T` follows the normal rules (section 6, 7) as a type that **may be a move type**:

- `T x` borrows the argument for reading, `mut T x` for changing, `own T x` takes it over; `return a;` from `T fn` returns a borrow of a parameter, `own T fn` must return a new value (`a.copy()` with `where T : Clone`).
- With `where T : Copy` values of `T` are copied like numbers (`b := a;` is a copy, `[v; N]` works).
- For a copy type the result is a copy: `x := p.getFirst();` with `Pair<i32, string>` gives an independent `i32`, exactly as if the method had been written for `i32`.

### 16.4 Generic structs and `impl`

```
struct Pair<A, B> { A first; B second; }

impl<A, B> Pair<A, B> where A : Clone where B : Clone {
    A fn getFirst(this) { return this.first; }
    own Pair<B, A> fn swap(this) { return Pair<B, A> { first = own this.second.copy(), second = own this.first.copy() }; }
}

Pair<string, i32> p = own Pair { first = "age", second = 30 };   // arguments found from the fields
q := own Pair<i32, bool> { first = 1, second = true };           // or written out
```

- A generic struct is always used with arguments (`Pair<string, i32>`); `Pair` alone is an error, except in a struct literal, where the arguments are found from the field values or the expected type.
- An `impl` of a generic struct declares its parameters and uses them in the same order: `impl<A, B> Pair<A, B>` (any names). The constraints of the struct apply automatically; `where` after the header can add more, and such methods exist only for types that have them.
- `Self` inside `impl` is the type of `this` (`Pair<A, B>`).
- A function without `this` is called `Pair::make(1, 2)` (arguments found) or `List<u8, 16>::empty()`.
- `copy struct Pair<A, B> where A : Copy where B : Copy` – every field must be copy, so the parameters need `Copy`.

**Generic methods (like Rust).** A method (or a function of a type without `this`) may have its own type parameters after its name, also in an `impl` of a non-generic type, with its own `where`:

```
impl File {
    pub own Result<File, Error> fn open<P>(P path) where P : AsRef<Path> { ... }
}
impl Path {
    pub own PathBuf fn join<P>(this, P path) where P : AsRef<Path> { ... }
}
f := own File::open("a.txt");          // P = string
g := own File::open(dir.join("b.txt"));   // P = PathBuf
```

The arguments are found from the values (`x.pick<i32>(...)` written out is not supported yet). Trait methods may have them too (Rust's `fn hash<H: Hasher>(&self, state: &mut H)`): `void fn feed<S>(this, mut S s) where S : Sink;` in the trait, and every impl writes the same parameters with the same bounds (else an error); such a method cannot have a default body yet.

### 16.5 Number parameters

A parameter written with an integer type is a **constant number** known when compiling – the basis of fixed-capacity collections without the heap:

```
struct Stack<T, usize N> where T : Copy { T[N] items; usize count; }

impl<T, usize N> Stack<T, N> where T : Copy {
    usize fn capacity(this) { return N; }
}

i32 fn sum<usize N>(i32[N] values) { ... }   // N found from the array: sum([1, 2, 3])

mut s := own Stack<u8, 16> { items = [0; 16], count = 0 };
```

- `N` can be an array length (`T[N]`, `[v; N]`) and a value of its type inside the code.
- An argument is a number or an integer constant (`List<u8, 16>`, `List<u8, MAX>`), a computation in `{ }`, or it is found from array lengths:

```
List<u8, { MAX * 2 }> a = own List::new();
b := own List<u8, { seats(5) }>::new();                  // `const usize fn seats(...)`
List<u8, { MAX > 10 ? 64 : 16 }> c = own List::new();
```

- **Only a number and a name stand there directly, everything else in `{ }`**, as in Rust, because `<` and `>` are also comparisons. This holds the same for types, functions and methods (`r.read<u8, { MAX * 2 }>(d)`). Without `{ }` it is an error that shows where to put them. In `{ }` stands one computation, without a `;`. (The length of an array needs no `{ }`: `i32[MAX * 2]`, §5.2.)
- As in the length of an array (§5.2), a type parameter can only stand alone: `Buf<N>`, not `Buf<N * 2>`.
- A struct's number parameter need not be the length of a field: `struct Buf<usize N> { usize used; }`. A lambda cannot use `N` (yet).

### 16.6 Traits

A trait lists methods a type must have; `Self` is that type. A struct gets a trait with `impl Trait for Struct`:

```
trait Shape {
    f64 fn area(this);
    string fn name(this);
}

struct Circle { f64 r; }

impl Shape for Circle {
    f64 fn area(this) { return 3.14159 * this.r * this.r; }
    string fn name(this) { return "circle"; }
}

void fn describe<S>(S s) where S : Shape { println("{0}", s.area()); }
```

- The impl must have exactly the trait's methods, with the same receiver, parameters and return type (`Self` replaced by the struct). The methods are also normal methods of the struct (`c.area()`).
- A generic struct implements a trait for all its arguments, or only for those that have some traits: `impl<T> Printable for Box<T> where T : Printable { ... }` – then `Box<i32>` is `Printable`, `Box<Point>` only when `Point` is.
- Enums get traits the same way (section 9.5).
- Trait methods take `this`/`mut this`/`own this`.
- **Lifetimes of a trait.** A trait whose values hand out something borrowed can declare a lifetime, like Rust's `trait Read<'a>`. It stands first in `<>`, and a bound or an `impl` names it the same way:
  ```
  trait Read<'a> {
      type Error;
      own Result<string<'a>, Error> fn text(mut this);        // tied to the source, not to `this`
  }
  struct Words { string<'x> all; usize at; }
  impl Read<'x> for Words<'x> {                             // the lifetime of `Words` is that of `Read`
      type Error = i32;
      Result<string<'x>, i32> fn text(mut this) { ... }
  }
  struct Access<'r, 'x> { &'r mut Words<'x> words; }        // of two, `'x` is the one of `Read`
  impl Read<'x> for Access<'r, 'x> { ... }

  // the text lives as long as what `r` reads from, also after `r` ends
  own Result<string<'t>, R::Error> fn second<R>(own R r) where R : Read<'t> { ... }
  ```
  The lifetime belongs to the trait, never to a type parameter or to `Self` (`R<'t>`, `Self<'t>` are errors). In a bound and in an `impl` it may be left out where no name is needed (`where R : Read`, `impl Read for Numbers`). Left out in an `impl`, it says that what the type itself borrows has nothing to do with the lifetime of the trait, as in Rust. `where T : Read, 'static` asks for a value that borrows nothing (what Rust writes as `for<'a> Read<'a>` for such types).

**Traits for built-in types.** Any code may implement a trait for a number type, `bool`, `char`, `string`, a slice (`impl Total for i32[]`, `impl AsRef<u8[]> for u8[]`; the impl is for every slice of that element type), all slices (`impl<T> Twice for T[]`, like Rust's `impl<T> ... for [T]`; it cannot stand beside an impl of the same trait for one slice type) or every fixed array (`impl<T, usize N> AsRef<T[]> for T[N]`, like Rust's `impl<T, const N: usize> ... for [T; N]`: always for every element type and length, bounds in `where`; `N` is the length inside the methods), like Rust: `impl Twice for i32 { i32 fn twice(this) { return this * 2; } }`, then `5.twice()`, `x.twice()`. `impl string { ... }`, `impl char { ... }` or `impl<T> T[] { ... }` without a trait is an error outside `std`: only the standard library gives built-in types methods of their own, like Rust (a deliberate exception from the rule that every program can do what std does); your own methods go through a trait. **Orphan rule, like Rust:** the trait or the type must come from your own code. `impl Equatable for string` is an error (both from the standard library); `impl Index<MyKey> for string` is fine (a type in the trait's arguments is yours); `impl Printable for Point[]` is fine when `Point` is yours. "Your own code" means everything outside `std` (Flint has no packages yet).

**Default bodies.** A trait method may have a body. An `impl` that leaves the method out gets this default; an `impl` that writes it replaces it:

```
trait Named {
    string fn name(this);                       // every impl must write this one
    own String fn describe(this) {              // the default
        return "this is " + this.name();
    }
}

impl Named for Shape { string fn name(this) { ... } }   // describe() is the default
impl Named for Dog {
    string fn name(this) { ... }
    own String fn describe(this) { ... }        // its own version
}
```

The default body is checked once, in the trait, as generic code: `this` (and a `Self` parameter) can use only the trait's own methods. A type with a method of that name in a plain `impl` keeps both (see below).

**Methods of the same name.** A type may have a method of the same name from several traits, or from a trait and its own `impl`, like Rust:

```
trait Pilot  { void fn fly(this); }
trait Wizard { void fn fly(this); }
impl Pilot  for Human { void fn fly(this) { println("plane"); } }
impl Wizard for Human { void fn fly(this) { println("broom"); } }

(h as Pilot).fly();     // plane
(h as Wizard).fly();    // broom
h.fly();                // error: `Human` has a method `fly` from several traits
```

`(value as Trait).method(...)` calls the method of that trait. It works for every trait and value, also where nothing is unclear, and the value is lent or given away as in `value.method(...)` (`(h as Pilot).up(3)` needs a `mut h`). For things of a type there is `(Type as Trait)::name`: a function without `this` and a constant.

```
(h as Pilot).up(3);                 // a method, on a value
own (Human as Pilot)::make()        // a function without `this`, on a type
(Jan as Doctor)::SALARY             // a constant
(Jan as Teacher<Math>)::SALARY      // a trait with type arguments
(T as Doctor)::SALARY               // in generic code
```

- `as` converts nothing, it only says which trait is meant. So it stands in parentheses directly before `.` or `::`, and `p := h as Pilot;` is an error. A value is converted with a cast, `(f64)x` (§12.1); `x as f64` is an error that says so.
- This is the only way to choose a trait. Rust also has `Pilot::fly(&h)`; in Flint that is an error with the new form in the help. The rule is: `.` is for a value, `::` for a type.
- The trait must declare the thing itself; a method of a trait it asks for (`trait A : B`) is chosen with `as B`. The arguments of a generic trait may be left out when a method's arguments decide, or when the type has only one impl of the trait.
- `x.method()` takes the method of the type's own `impl` first. In generic code the bounds decide: with `where T : Pilot` the call `t.fly()` is the pilot's, with both traits it must be written out.
- `(Human as Pilot)::make` without `( )` is a function value like `Human::make`; for a type parameter, a tuple or a generic type it can only be called. A method cannot be a value.

**Generic traits.** A trait may have type parameters: `trait Convert<T> { ... }`. An impl names the arguments (`impl Convert<f64> for Celsius`), a bound too (`where X : Convert<f64>`); a call checks that the type's impl has the same arguments (*"`Wrap<i32>` has `Convert<i32>`, but `X` of `twice` needs `Convert<f64>`"*). A type may have a generic trait once for each list of arguments, like Rust (`Convert<f64>` and `Convert<i32>` together, `Vec2 * f64` and `Vec2 * Vec2`): a call `x.convert()` or an operator picks the impl whose parameters fit the arguments (an exact type wins over a literal that fits several; when none or more than one fits, it is an error). A type parameter needs the trait with one set of arguments.

```
trait Convert<T> { T fn convert(this); }
impl Convert<f64> for Celsius { f64 fn convert(this) { return this.deg * 1.8 + 32.0; } }
impl<T> Convert<T> for Wrap<T> where T : Copy { T fn convert(this) { return this.inner; } }
f64 fn twice<X>(X x) where X : Convert<f64> { return x.convert() * 2.0; }
```

**Traits for tuples.** A trait can be given to a tuple type, like in Rust, by any code. The parts may be types, parameters of the `impl`, or both, and also nested (`(A, List<B>)`, `(T[N], i32)`):

```
impl Describe for (string, u16) { ... }                          // one tuple type
impl<A> Describe for (A, Point) where A : Describe { ... }       // some parts
impl<A, B> Describe for (A, B, i32) where A : Describe where B : Describe { ... }   // every tuple of this length
impl<T> Describe for (T, T) { ... }                              // both parts of the same type
```

- Every length is its own `impl` (`(A, B)` is not `(A, B, C)`), as in Rust. Inside, `this.0`, `this.1` are the parts and `Self` is the tuple type.
- Everything traits have works: functions without `this` (`T::make()`), associated types, default methods, generic traits (`impl Into2<f64> for (i32, i32)`), operators and indexers with an argument type of yours.
- `impl (A, B) { ... }` without a trait is an error, and so is a parameter used neither in the tuple nor in the trait's arguments. The orphan rule is Rust's: a trait of std cannot be given to a tuple, not even to one with your types inside (`impl Printable for (Point, i32)` is an error), unless an argument of the trait is your type.
- Two impls of one trait that fit the same tuple are an error (`(A, i32)` and `(string, B)` both fit `(string, i32)`). Only the types count, not the `where`: Rust also accepts such a pair when a `where` proves that they never meet; Flint does not do so yet.
- A number literal in a tuple given to generic code takes the type of the only `impl` that fits, like Rust's inference: `connect(("localhost", 80))` with `impl ... for (string, u16)` makes 80 a `u16`.

**Traits for `Result` and `void`.** `Result<T, E>` gets traits by the same rules as a tuple: `impl<T, E> MyTrait for Result<T, E> where T : MyTrait { ... }`, `impl MyTrait for Result<i32, string>`; its built-in methods (`isOk`, `unwrap`...) stay. `T` may be `void` here (a `Result<void, E>`), so `impl MyTrait for void { ... }` is possible too, like Rust's `impl MyTrait for ()`. `Option` cannot get an `impl` yet.

**Blanket impls.** `impl<T> Trait for T` gives the trait to every type, or with a `where` to every type that has other traits, like Rust's blanket impls: `impl<T> Describe for T where T : Printable { void fn describe(this) { println("value: {0}", this); } }`, then `5.describe()`, `"hi".describe()`, also on structs and in generic code. Only a trait can be given this way (`impl<T> T { ... }` is an error); the orphan rule needs the trait to be your own. A type may have a blanket impl and its own impl of the same generic trait with other arguments (`Borrow<T> for T` and `Borrow<string> for String`); a call picks by the trait's arguments, the type's own impl first. Limits: two blanket impls cannot have a method of the same name yet.

**Impl parameters used only by the trait.** A parameter of `impl<...>` may appear only in the trait's arguments, like Rust: `impl<K, V, Q> Index<Q> for HashMap<K, V> where K : Borrow<Q> where Q : Hash, Equatable` makes `ages["Bob"]` work on a `HashMap<String, i32>`. Such a parameter becomes a type parameter of every method of the impl and is chosen at each use from the arguments (`Q = string`); a number literal takes the type the `where` allows (`m[5]` on `HashMap<u64, V>` is a `u64`). The trait's argument may also be a type with such parameters in it, types or numbers, and the impl may be for any type: `impl<T, usize N> Equatable<List<T, N>> for T[]` (`slice == list` in `std::heapless`), `impl<usize R, usize C> Mul<Matrix<R, C>> for f32` (`2.0 * m` for a matrix of any size). A `where` about such a parameter is checked at each use, also in `where S : Mul<Matrix<2, 3>>`. A parameter used neither by the type nor by the trait's arguments is an error, and so is a second impl of the same trait for the same type that could fit the same arguments (`Mix<G<T>>` and `Mix<G<bool>>`; `Mix<G<T>>` and `Mix<i32>` may stand side by side).

**A method may require a trait of its impl's parameter**, like Rust: `bool fn same<Q>(this, Q q) where T : Borrow<Q> where Q : Equatable` in `impl<T> Box2<T>`. Inside the method `T` has the trait; a call checks it with `T` from the receiver and `Q` from the arguments (*"`same` needs `i32 : Borrow<string>` here"*). Only a method with type parameters of its own may do this.

**Methods without `this`.** A trait method may have no `this` (`own Self fn make();`, `i32 fn size();`); an impl gives it like any function of the type, and generic code calls it on the type parameter: `own T fn build<T>() where T : Make { return T::make(); }`. (Inside a trait's default body `Self::make()` is not supported yet.)

**Constants of traits.** A trait may ask every type for a constant, like Rust. With a value it is the default, which an `impl` may replace:

```
trait Shape {
    const u32 SIDES;                        // every `impl` must give a value
    const u32 CORNERS = Self::SIDES;        // the default
}
impl Shape for Square { const u32 SIDES = 4; }

u32 fn both<A, B>() where A : Shape where B : Shape { return A::SIDES + B::SIDES; }
println("{0} {1}", Square::SIDES, Square::CORNERS);     // 4 4
```

- The `impl` gives the constant with the type from the trait; a missing one, one the trait does not have and another type are errors. `pub` is not written: the constants are as public as the trait.
- Generic code reads it from the type parameter (`T::SIDES`, also `T::Error::CODE` of an associated type), a trait's default methods and values from `Self`. Such a value is not known before the type is, so it cannot be a length (`i32[T::SIDES]` is an error, as in Rust). It is computed when compiling for every type that is used: with `const u32 ANGLE = 360 / Self::SIDES;` the program compiles as long as nothing uses `ANGLE` of a type with `SIDES = 0`.
- `Type::NAME` takes the constant of the type's own `impl` first, then the one of a trait. When two traits give the type a constant of that name, it is an error; `(Square as Shape)::SIDES` says which one is meant (Rust's `<Square as Shape>::SIDES`), also as a length: `i32[(Square as Shape)::SIDES]`.
- Every type that can have the trait can have its constants: `i32::SIDES`, slices, tuples. With `impl<T> Twice for T where T : Shape { const u32 TWICE = T::SIDES * 2; }` every type with `Shape` has `TWICE`: `Square::TWICE`, and `T::TWICE` in generic code with `where T : Shape`.

**Associated types.** A trait may leave a type to each impl, like Rust: `type Output;` in the trait (its methods use `Output` or `Self::Output`), `type Output = Vec2;` in every impl (required, like Rust, also when the method's return type already says it). Generic code names it `T::Output` (from the trait of `T` that has it; when two of its traits have `Output`, `T::Output` is an error).

```
trait Plus<T> {
    type Output;
    own Output fn plus(this, T other);
}
impl Plus<Vec2> for Vec2 {
    type Output = Vec2;
    Vec2 fn plus(this, Vec2 o) { return Vec2 { x = this.x + o.x, y = this.y + o.y }; }
}
own T::Output fn sum<T>(T a, T b) where T : Plus<T> { return a.plus(b); }
```

**An associated type in a bound.** `where I : Iterator<Item = T>` asks for an iterator of `T` values (like Rust); among the arguments of the trait it comes after the types: `where M : Convert<i32, Output = f64>`. Another type is an error at the call (*"`Item` of `C` is `i32`, but `I` of `f` needs `Iterator<Item = u8>`"*). A trait can ask the same of its own associated type: `type IntoIter : Iterator<Item = Item>;`. Limit (for now): a method cannot ask it of a parameter of its `impl`; write it at the `impl`.

**Default types of trait parameters.** `trait Equatable<T = Self> { ... }`: an argument that is not written is the default type, like Rust's `PartialEq<Rhs = Self>`. So `impl Equatable for P` is `P` with `P`, `impl Equatable<i32> for P` is `P` with `i32`, and a type may have both; the same in `where`. Any trait can do it. The default can be any type, also made of `Self` and earlier parameters (`trait A<T = List<Self>, U = Option<T>>`); parameters with a default come after the others.

**Supertraits.** `trait Loud : Named { ... }`: a type with `Loud` must have `Named` too (an impl without it is an error), a bound `where T : Loud` brings `Named` along, and `Loud`'s methods may use `Named`'s methods and associated types. An associated type can get bounds too: `where T::Label : Printable`. An impl may need less than the trait: a method with `this` fits a trait method with `mut this`.

**Deliberate difference from Rust: an impl may ask for less.** Rust wants the receiver exactly as the trait writes it (`&mut self` stays `&mut self`). In Flint a method with `this` also fits a trait method with `mut this` (never the other way round). Code that knows the type uses the impl's receiver: `Atomic`'s `addAssign(this, ...)` lets `COUNT += 1` work on a non-`mut` `static`. Generic code knows only the trait, so there the trait's receiver counts: in `void fn f<T>(T x) where T : AddAssign<i32> { x += 1; }` `x` must be `mut` (`mut T x`), even for a `T` whose impl takes only `this`. So a bound never promises more than the trait says.

### 16.7 Built-in traits

The built-in traits are ordinary Flint code in `std/core.fl` (module `std::core`, like Rust's `core`), and every file sees them through the prelude (§17.2). The compiler knows them only by that path (`std::core::Add` is `+`, like Rust's lang items), never the types that implement them. A file may use their names for its own things too (its own declaration wins over the prelude). Traits with an associated type need it in every impl: `Deref` / `DerefMut` (`type Target = T;`), `Index<K>` / `IndexMut<K>` (`type Output = T;`), `Sliceable` (`type Item = T;`), `Iterable` (`type Iter = X;`), `Add<T>`... / `Neg` / `Not` (`type Output = R;`).

Known exceptions (to be revised): `Copy` and `Enum` are given by the compiler (`copy struct`, enums without data), `Printable` uses the built-in type `Writer`, and numbers and `bool` get their operator traits from the compiler (see *Plain operator traits*).

| Trait | Method | Gives | Built-in types that have it |
|---|---|---|---|
| `Comparable` | `i32 fn compare(this, Self other)` (negative / 0 / positive) | `<` `>` `<=` `>=` | numbers, `char`, `string`; in std `bool`, `String`, `Box<T>`, `List<T>`, `Option<T>` (`None` first), arrays, slices and tuples (up to 8) of comparable values, element by element |
| `Equatable<T = Self>` | `bool fn equals(this, T other)` | `==` `!=`; `T` is the type of the right side (`impl Equatable<i32> for P` gives `p == 5`; `5 == p` needs `impl Equatable<P> for i32`), an array is lent as a slice for it | numbers, `bool`, `string`, enums, pointers, tuples, arrays and slices of equatable values; in std `List<T>` with `T[]` and the other way round |
| `Printable` | `void fn write(this, mut Writer out)` | `print`, `string::format`, `toString()` | numbers, `bool`, text, enums, tuples and arrays of printable values |
| `Copy` | – | implicit copies | copy types (section 6.1); declared with `copy struct`, never with `impl` |
| `Sliceable` | `T[] fn slice(this)` | `x[i]`, `x[$]`, `x[a..b]`, `foreach` (also `mut`), passing `x` where `T[]` / `mut T[]` is expected | – (arrays and slices behave so already) |
| `Iterable` | `X fn iter(this)` (`X` = an array, a slice, a `Sliceable` type or an `Iterator`) | `foreach (v in x)` goes through `x.iter()` (read only) | – |
| `Iterator` | `own Option<Item> fn next(mut this)` (`type Item = T;`) | `foreach (v in it)`: `next()` until `None` (§13.2). Every one also gets `skip(n)` (without the first `n`) and `sizeHint()` → `(usize, Option<usize>)` (how many values come at least and at most; written by those who know) | `fs::ReadDir` |
| `IntoIterator` | `own IntoIter fn intoIter(own this)` (`type Item = T; type IntoIter = I;`) | nothing in the language: functions take `own I items where I : IntoIterator<Item = T>` | every `Iterator` (itself), ranges, `List<T>` (gives its values) |
| `Extend<T>` | `void fn extend<I>(mut this, own I items) where I : IntoIterator<Item = T>` | nothing in the language: `list.extend(own other)`, `list.extend(0..<5)` | `List<T>`, `String` (`char`, `string`, `String`), `HashMap<K, V>` (pairs `(K, V)`), `HashSet<T>` |
| `RangeBounds<T>` | `Bound<T> fn startBound(this)`, `endBound(this)` | nothing in the language: functions take any range (`list.drain(1..)`) | all ranges; `..` only for `usize` |
| `AsRef<T>` | `T fn asRef(this)` (a cheap borrow as `T`) | nothing in the language: functions take `P path where P : AsRef<Path>` or `C data where C : AsRef<u8[]>` (like Rust) | `string` and `u8[]` as `u8[]`, every array `T[N]` as `T[]`, `string` as `string`; in std also `String`, `List<T>` (as `T[]`), `Path`, `PathBuf` |
| `Default` | `own Self fn default()` | nothing in the language: generic code calls `T::default()`, `entry(k).orDefault()` | numbers (0), `bool` (`false`), `char` (`'\0'`), `string` (`""`), arrays `T[N]` of them; in std `String`, `List<T>`, `Box<T>`, `HashMap<K, V>`, `HashSet<T>` (empty), `Option<T>` (`None`), tuples (up to 8). Own types get it by `#[derive(Default)]` or by hand. Differences from Rust: `i32::default()` cannot be called directly on a built-in type yet (`T::default()` with `T = i32` works) |
| `Enum` | `usize fn index(this)` (`E::count()` is `usize` too), and `E::count()`, `E::fromIndex(i)` | position of a variant (§9.4) | every enum without data; never with `impl`. Includes `Copy`, `Equatable`, `Printable` |
| `Clone` | `own Self fn copy(this)` | `own x.copy()` | every type without `Drop` whose parts all have it (numbers, `bool`, pointers, tuples, arrays, enums, structs); in std also `Box`, `List`, `String`, `heapless::List` |
| `Fn`, `FnMut`, `FnOnce` | written `bool Fn(i32)` in `where` | calling: `f(x)` with `where F : bool Fn(i32)` (§8.4) | functions and lambdas; never with `impl` |
| `Drop` | `void fn drop(mut this)` | runs automatically when the owner of the value ends | `Box` and `List` of `std::heap`, `Arc`, `MutexGuard` |
| `Deref` | `T fn deref(this)` (a borrow of the value inside) | `.field` / `.method()` reach the value inside (automatic dereference), `*b` is the value | `Box`, `Arc`, `MutexGuard` |
| `DerefMut` | `mut T fn derefMut(mut this)` (the same `T`) | changes through `.field` / `mut this` methods / `*b = v`; needs `Deref` too | `Box`, `MutexGuard` |
| `Index<K>` | `T fn index(this, K key)` | `x[key]` with a key of type `K` (one impl per key type); for structs, enums and built-in types | – |
| `IndexMut<K>` | `mut T fn indexMut(mut this, K key)` (the same `T`) | changes of `x[key]`; needs `Index<K>` too | – |
| `Get<T>` | `T fn get(this)` (a copy, `T` is `Copy`) | the place read as a value: `x := c`, `println("{0}", c)`, `c > 5` | `Atomic` |
| `Set<T>` | `void fn set(this or mut this, T value)` | `c = v` with a `T` (a value of the type itself is still an ordinary assignment) | `Atomic` |
| `AddAssign<T>`, `SubAssign<T>`, `MulAssign<T>`, `DivAssign<T>`, `RemAssign<T>` | `void fn addAssign(this or mut this, T value)` … | `c += v`, `-=`, `*=`, `/=`, `%=`; with an integer `T` also `c++;` / `c--;` (statements only, they have no value) | `Atomic` (`AddAssign`, `SubAssign`) |
| `BitAndAssign<T>`, `BitOrAssign<T>`, `BitXorAssign<T>`, `ShlAssign<T>`, `ShrAssign<T>` | `void fn bitAndAssign(this or mut this, T value)`, `bitOrAssign`, `bitXorAssign`, `shlAssign`, `shrAssign` | `c &= v`, `\|=`, `^=`, `<<=`, `>>=` (§14.5) | `Atomic` (the first three) |
| `OneAccessPerStatement` | none (a marker) | a place of the type may be used only once in a statement: `c = c + 1`, `x := c + c` are errors | `Atomic` |
| `InnerMut` | none (a marker) | the value may change through a read-only borrow (`this`): inside `unsafe` its methods may add `mut` to a pointer into it (§15.5a). A `const` of it (or of a value holding it) is an error, `.copy()` of it is an error, a `copy` type cannot have it | `Atomic`, `Mutex`, `OnceLock`, `LazyLock` |
| `Send` | none (a marker, `unsafe trait`) | the value may go to another thread (below) | everything but pointers and what holds them |
| `Sync` | none (a marker, `unsafe trait`) | several threads may read the value at once; a `static` needs it (below) | everything but pointers, `InnerMut` types and what holds them |
| `Termination` | `i32 fn report(own this)` | the result of `main`: its exit code (§2) | `void`, `i32`, `Result<T, E>` |
| `NoDrop` | none (a marker) | the fields of the type are not cleaned up when its value ends; the type may be a field of a `union` (§9.6). Not with `Drop` or `copy` | `ManuallyDrop` |
| `Add<T>`, `Sub<T>`, `Mul<T>`, `Div<T>`, `Rem<T>`, `BitAnd<T>`, `BitOr<T>`, `BitXor<T>`, `Shl<T>`, `Shr<T>` | `R fn add(this, T other)`, `sub`, `mul`, `div`, `rem`, `bitAnd`, `bitOr`, `bitXor`, `shl`, `shr` | `a + b` with `b` of type `T` gives `R` (a copy type, or `own R fn` for a new value of a move type); `T` is the right side | numbers (`Add<i32> for i32`..., `Shl`/`Shr` of any integer), `bool` (`BitAnd<bool>`...) |
| `Neg`, `Not` | `R fn neg(this)`, `R fn not(this)` | `-a`, `!a` | signed integers and floats (`Neg`), integers and `bool` (`Not`) |

A struct with `impl Comparable` / `impl Equatable` / `impl Printable` can use the operators and `print` directly (`p < q`, `p == q`, `println("{0}", p)`, also inside tuples and arrays). The methods also exist on built-in types: `3.compare(5)`, `"a".equals(b)`, `own "x".toString()`. The arithmetic and bit operators go through the traits `Add`... below.

**`NoDrop`** says that the fields of a type are not cleaned up when its value ends: whoever has it does that. It is what `ManuallyDrop` is made of, and any program can use it: `impl NoDrop for Handle { }`. Only for structs and unions that are not `copy`; together with `Drop` it is an error. (Rust has no such trait: there only its own `ManuallyDrop`, known to the compiler, does this.)

**`Send` and `Sync`** (like Rust) say what threads may do with a type. `Send`: a value may be given to another thread. `Sync`: several threads may use the same value through read-only borrows; `T` borrowed (`T x`, `&T`) is `Send` exactly when `T` is `Sync`.

- Nobody writes them for ordinary types: a type has them when **all its parts** have them (fields, elements, what a closure keeps). Raw pointers have neither, because the compiler does not know who else has them, and a type with `InnerMut` has no `Sync` by itself.
- Whoever writes a type with a pointer or `InnerMut` that is safe between threads says so: `unsafe impl Send for Handle { }`, for a generic type with what it needs, `unsafe impl<T> Sync for Lock<T> where T : Send { }`. It is `unsafe` because the compiler cannot check it. The compiler knows only what the two traits mean, no type of the library: `Box`, `Mutex`, `Atomic`, `Arc` have these lines in their Flint code too.
- A function that gives a value to another thread asks for it in its header: `where T : Send`. A type with a pointer that does not fit gives an error that names the part: *"it uses `g`, a `std::sync::MutexGuard<i32>`"*.
- The type of a non-`mut` `static` must be `Sync`.

**`unsafe trait`**: a trait may say that whoever implements it promises something the compiler cannot check. It is declared `unsafe trait Name { }` and then needs `unsafe impl Name for T { }`; `unsafe impl` of an ordinary trait is an error. Any program can declare one.

**`InnerMut`** ("interior mutability", like Rust's `UnsafeCell`, but a trait instead of a special type) is how a type says that it changes through `this`. It is the only way: no library type has rights a program does not have. A program can write its own:

```
struct Counter { u32 hits; }
impl InnerMut for Counter { }
impl Counter {
    void fn hit(this) { unsafe { atomicAdd((*mut u32)&this.hits, 1, Ordering::Relaxed); } }
}
static Counter C = Counter { hits = 0 };     // a plain `static`, changed by C.hit()
```

**Operator traits** (`Get`, `Set`, `...Assign`, `OneAccessPerStatement`) work for any type, like `Deref` and `Index`; the compiler knows the traits, not the types that implement them. The method may take `this` (the value changes through a read-only borrow, like `Atomic` in a non-`mut` `static`) or `mut this` (then the variable must be `mut`). A place whose type has them acts through them only where a value of another type is wanted: a parameter, field or `own` of the type itself, a method call (`c.swap(...)`), `.field` and `[ ]` still use the value itself. The checker records the uses, rewrites them to the method calls (`c.get()`, `c.set(5)`, `c.addAssign(1)`) and checks the program again, so the interpreter and the native compiler see only ordinary calls.

**Plain operator traits** (`Add`, `Sub`, ..., `Neg`, `Not`), like Rust's `std::ops`: `a + b` on a struct or enum `a` becomes `a.add(b)`, `-a` becomes `a.neg()`. The method reads `this` and the right side and gives a new value; what it gives (`R`, the trait's `type Output`) is the result type of the operator. The left side may also be a built-in type with such an impl (`impl Mul<Vec2> for f32` gives `k * v`); a number literal there takes the type that has the impl (`2.0 * v`), when there is only one. A type may have each trait once per right-side type (`Mul<f64>` and `Mul<Vec2>`); the operator picks the impl by the type of the right side, and `c += v`, `c = v` pick their `AddAssign<T>` / `Set<T>` the same way. Like Rust, `a += b` does **not** fall back to `a = a + b`: it needs `AddAssign` (the error says so). Joining texts with `+` is still built in (to be moved to std).

Numbers and `bool` have these traits too, so bounds can ask for them: `where T : Copy, Add<T>` accepts `i32`, `f64` and a `copy struct` with `impl Add`, but not `bool`. This is a **known exception**: the compiler gives them to the built-in types instead of `impl Add<i32> for i32 { ... }` written out in `std/core.fl` (about 150 impls; Rust generates them with macros); to be revised. Operators on a type parameter (`a + b` with `a` of type `T`, even with `where T : Add<T>`) are not supported yet: a bound only limits which types fit (like `Atomic`'s `fetchAdd`, §17.8).

```
copy struct Vec2 { f64 x; f64 y; }
impl Add<Vec2> for Vec2 { type Output = Vec2; Vec2 fn add(this, Vec2 o) { return Vec2 { x = this.x + o.x, y = this.y + o.y }; } }
impl Mul<f64> for Vec2 { type Output = Vec2; Vec2 fn mul(this, f64 k) { return Vec2 { x = this.x * k, y = this.y * k }; } }
impl Mul<Vec2> for Vec2 { type Output = f64; f64 fn mul(this, Vec2 o) { return this.x * o.x + this.y * o.y; } }
impl Neg for Vec2 { type Output = Vec2; Vec2 fn neg(this) { return Vec2 { x = -this.x, y = -this.y }; } }
c := a + b * 2.0;   d := -c;   dot := a * b;
```

**`Printable`** writes the text of a value into a `Writer` (like Rust's `Display` with a `Formatter`), so printing never needs the heap:

```
impl Printable for Point {
    void fn write(this, mut Writer out) {
        out.format("({0}, {1})", this.x, this.y);   // or out.write(value) for one value
    }
}
println("{0}", p);                     // (1, 2)
t := own p.toString();        // the same text as a new `String`
```

`Writer` is a built-in type that only exists as this parameter; it has `out.write(value)` (any printable value) and `out.format(text, values...)` (§12.2). An old `own string fn toString(this)` in an `impl Printable` gives an error that explains `write`.

**`std::fmt::Write`** (Rust's `core::fmt::Write`) is for everything text can be sent to: a display, a serial line, a log. The type says how to send a piece of text and gets `format` with the rules and the compile-time check of §12.2:

```flint
use std::fmt;

struct Display { ... }
impl fmt::Write for Display {
    Result<void, fmt::Error> fn writeText(mut this, string text) { ...; return Ok(); }
}

display.format("{0} ms, best {1}", time, best).unwrap();
void fn report<W>(mut W out, i32 time) where W : fmt::Write { out.format("{0} ms", time).unwrap(); }
```

`format` is a default method, so it works on any type with the trait, also in generic code (Rust: `write!(display, ...)`). It needs no heap: in a `#![noStd]` program (§18.5) every piece goes to `writeText` at once and the text can be any length; in other programs the text is put together first and `writeText` gets it whole. When `writeText` gives an error, nothing more is sent and `format` returns it. `fmt::Error` says only that writing failed, as in Rust.

**`Clone`** says how `own x.copy()` makes another value. Nobody has to write it for ordinary types: a type has it when all its parts do (Rust needs `#[derive(Clone)]`; here it is automatic). A type with `Drop` has none, because two copies would clean up the same thing twice; it gets it from its own `impl`, which copies what the value owns:

```
impl<T> Clone for Vec<T> where T : Clone {
    own Vec<T> fn copy(this) {
        mut v := own Vec<T>::new();
        foreach (x in this.all()) { v.push(own x.copy()); }
        return v;
    }
}
```

`x.copy()` on a type without `Clone` (also when only some part of it has none, e.g. a struct holding a `File`) is an error that names that part. Generic code asks for it with `where T : Clone`; a `Copy` type has it too.

**`Drop`** is code that runs when a value is cleaned up: when the variable that owns it ends (at the end of its block, also through `return`, `break` and `try`), when a new value is assigned to it, or when the value is a temporary that nobody keeps (at the end of the statement). Variables are cleaned up in reverse order of declaration; a struct's `drop` runs before its fields are cleaned up (in their order); a list cleans up its values in order. A value that was given away (`own x`, also in only one branch of an `if`) is cleaned up by its new owner only, so exactly once. Only a plain `struct` can have `Drop` (not a `copy struct`, not an enum), and `x.drop()` cannot be called by hand. To end a value before the end of its block, put it in a block of its own (§13) or give it to the function `drop(own x)` (`std::mem`, in the prelude): it takes the value over and ends at once, so its `Drop` runs there, and `x` cannot be used afterwards. Like in Rust, `drop` is an ordinary empty function `pub void fn drop<T>(own T value) { }`.

```
struct File { string name; }
impl Drop for File {
    void fn drop(mut this) { println("closing {0}", this.name); }
}
```

`drop` may use what the value borrows, so that must live longer than the value (Rust's drop check). This holds for a type with `Drop` that keeps a borrow and for everything that owns such a value (a struct, enum, tuple, array, closure, `List<Show>`):

```
struct Show { string text; }
impl Drop for Show { void fn drop(mut this) { println("{0}", this.text); } }

mut a := own Show { text = "x" };
s := own String::from("hello");
a.text = s;                 // error: `a` borrows `s`, which ends before `a` is cleaned up
```

Declare `s` before `a`. For the same reason `s` cannot be changed or given away while `a` lives, even when `a` is not used any more; end it first with `drop(own a)` or a block of its own.

In a generic type a type argument that borrows counts the same way, so also for `Box`, `List`, `HashMap` and other collections: what a `List<string>` or `List<&i32>` holds must be declared before the list, and stays borrowed until the list ends. (Rust's own collections are more lenient there through the unstable `#[may_dangle]`; a collection written in a Rust program behaves like here.)

**`Deref` and `DerefMut`: automatic dereference** (like Rust). A type that wraps one value (`Box<T>`, the guard of a `Mutex`, a struct of the program) lets the value inside be used directly through it:

```
mut b := own Box::new(own Player { name = own String::from("Jan"), hp = 10 });
println("{0}", b.hp);          // b.deref().hp
b.hp = 20;            // b.derefMut().hp = 20
b.heal(5);            // b.derefMut().heal(5)  (`heal` takes `mut this`)
foreach (i in b.items) { ... }
```

- It happens for `.field` and `.method()` (also `.len` of a wrapped array), and for `[ ]`, slices (`g[1..3]`) and `foreach` on a wrapper of an array or list (`TABLE[3]`, `g[0] = 5`, `foreach (x in g)`), like Rust. `.field` / `.method()` go through the wrapper only when it has no such field or method itself: its own ones win (that is why `Box` keeps `get`, `set`, `take`). Wrappers inside wrappers are opened one after another (`Box<Box<Pos>>`).
- A private field or method of the wrapper does not hide a member of the value inside with the same name from code that cannot use the private one (like Rust): `b.data` on a `Box<Point>` is the `data` of the `Point`.
- Reading uses `deref`, a change (`=`, `+=`, `++`, `mut` borrow, `f(mut b.x)`, a `mut this` method) uses `derefMut`; without `impl DerefMut` a change is an error. The wrapper variable must allow the change (`mut b`), as for its own fields.
- A method with `own this` cannot be called through a wrapper (it would take the value out); take it out first (`own b.take()`).
- `deref` returns a borrow of the value (`T fn deref(this) { return this.value; }`), `derefMut` a `mut` borrow of the same type; other headers are errors. Only structs can have them.
- `*b` is the whole value inside (like Rust), and it is safe: no `unsafe`, because the wrapper itself guarantees the value exists. `*b = v;`, `*b += 1;`, `(*b)++`, `*g = *g * 10;` change it (through `derefMut`), `x := *b;` reads it (a copy for copy types, a read borrow of the value inside for others, which keeps `b` borrowed), `(*b).x`, `(*b).push(5)`, `**bb` for a wrapper in a wrapper. The value cannot be taken out with `*` (`own *b` is an error); use a method of the wrapper (`own b.take()`) or a copy (`own (*b).copy()`).
- `*` on a raw pointer (§15.3) still needs `unsafe`.
- **Deref coercion, like Rust.** Where a borrow of `T` is expected (a parameter, a typed variable `T t = x;`, an assignment, `return`) and the value is a type whose `deref` leads to `T` (also over several steps), the compiler lends `*x` (`**x` ...): `greet(name)` with a `String name` for `string`, `show(b)` with a `Box<Player>` for `Player`, `heal(mut b)` lends `mut *b` through `derefMut`. Nothing here knows `String`: std writes `impl Deref for String { type Target = string; ... }` (and for `String<N>`), and any type of a program can do the same. A new value is lent only to a parameter, for the call (`greet(own String::from("x"))`); a variable cannot keep a borrow of it (`string s = own n.toString();` is an error), and neither can a field or a `return`: `string fn name() { return String::from("x"); }` or `p.name = make();` is an error like in Rust (the new `String` ends with the statement); return it as `own String fn`. An `own` parameter never gets a coercion.

**`Index<K>` and `IndexMut<K>`: indexers** (like Rust; C# `this[...]`). `x[key]` with a key of any type, for example a `string`:

```
impl Index<string> for Config {
    type Output = Entry;
    Entry fn index(this, string key) { return this.items[this.find(key)]; }
}
impl IndexMut<string> for Config {
    type Output = Entry;
    mut Entry fn indexMut(mut this, string key) { return this.items[this.find(key)]; }
}
impl Index<i32> for Config {           // a second indexer, for another key type
    type Output = i32;
    i32 fn index(this, i32 i) { return this.items[i].value; }
}

println("{0}", cfg["port"].value);   // index
cfg["port"].value = 8080;   // indexMut (cfg must be `mut`)
cfg["log"].hist.push(5);    // a `mut this` method: indexMut
e := cfg["port"];           // a borrow: cfg stays borrowed while e is used
println("{0}", cfg[0]);
```

- A type can have one `Index<K>` for each key type; `x[key]` picks the one whose key type is the type of `key` (an integer literal fits any integer key when only one does). A key type without an indexer is an error that lists the key types.
- `index` takes `this` and the key and returns a borrow of the element (or a copy of a number); `indexMut` takes `mut this` and the same key and returns a `mut` borrow of the same type, and it needs `Index<K>` for the same key. A change of an element (`=`, `+=`, `++`, a `mut this` method) goes through `indexMut`; without `IndexMut<K>` it is an error.
- `indexMut` may give a number: `mut i32 fn indexMut(mut this, string key) { return this.values[this.find(key)]; }`, so `counts["a"] += 1`, `counts["a"] = 5`, `counts["a"]++` and `inc(mut counts["a"])` write into the collection with one lookup (like Rust). `x := counts["a"]` is a copy. The read `counts["a"]` in `counts["a"] += 1` also goes through `indexMut`.
- Through a wrapper (`Box`, the guard of a `Mutex`, a type with `Deref`) the indexer of the value inside is used: `g["a"] += 1`. `index` / `indexMut` are used only through `[ ]`.
- Indexers come before `Sliceable`: a type with both uses its indexers for `[ ]`.

**Methods of slices** (like Rust's `[T]`), written once in `std/core.fl` as `impl<T> T[]`:

| Method | Meaning |
|---|---|
| `isEmpty()` | whether there are no elements (the length is the property `.len`) |
| `first()`, `last()`, `firstMut()`, `lastMut()` → `Option<T>` | a borrow of the element, `None` when empty |
| `get(i)` → `Option<T>`, `getMut(i)` → `Option<&mut T>` | the element, `None` outside the slice |
| `get(a..<b)` → `Option<T[]>`, `getMut(a..<b)` → `Option<&mut T[]>` | a part (any kind of range), `None` outside the slice |
| `swap(a, b)`, `reverse()` | change the order in place |
| `contains(v)`, `indexOf(v)` → `Option<usize>` | search (when `T` is `Equatable`) |

An array has them too (`[3, 1].first()`: like in Rust, a method is looked up on the type itself, then through `Deref`, and an array at last as a slice of all its elements). So does every type whose `Deref` leads to a slice: `List` of both libraries, and your own:

```
struct Bag { List<i32> items; }
impl Deref for Bag { type Target = i32[]; i32[] fn deref(this) { return this.items.slice(); } }
impl DerefMut for Bag { mut i32[] fn derefMut(mut this) { return this.items[0..$]; } }
// bag.first(), bag.get(1..<3), bag.reverse()
```

`Sliceable` alone gives `x[i]` and `foreach`, not these methods. `get` is the trait `SliceGet<R>` with an impl for `usize` and for each kind of range. An `Option<T[]>` keeps a borrow: the source cannot change while it is used.

**`Sliceable` and `Iterable`** let a struct of the program be used like an array. `slice()` returns the elements as a slice of the struct's own data (`return this.items[0..<this.count];`); the compiler then treats `list[i] = v` like a change of `list` itself (so `list` must be `mut`), and `list[i]` is checked against the length of the slice. `iter()` may build a new value (e.g. a `List` of the members of a `Set`). Both are used for concrete types only; `where T : Sliceable` in generic code does not give `[ ]` yet – take a `T[]` parameter instead.

---

### 16.8 Generic enums

An enum can have type parameters like a struct; its variants use them:

```
enum Tree<T> where T : Printable {
    Leaf(T),
    Pair(T, T),
    Node { T value, i32 depth },
    Empty,
}

t := Tree::Leaf(3);                 // Tree<i32>, found from the data
Tree<string> p = Tree::Pair("a", "b");
e := Tree<f64>::Empty;              // no data: the arguments are written out (or come from where the value goes)
```

- The arguments are found from the data of the variant, then from where the value goes (return type, typed variable, parameter); otherwise they are written after the enum name: `Tree<f64>::Empty`, `Option<i32>::None`. `Tree` alone as a type is an error.
- Constraints (`where`) are checked at every use, like for structs.
- Copy or move: like a non-generic enum (data-less is copied, with data it moves; `copy enum Pair<T> where T : Copy`). Only the built-in `Option<T>` is copied automatically when `T` is (like `Result`).
- Only type parameters (no number parameters like `usize N`) for now. A variant cannot hold its own enum, also not with other arguments (`W(Wrap<Option<T>>)` inside `enum Wrap<T>` would nest without end).

### 16.9 Variadic functions

A function can take **any number of values of different types** (like D's variadic templates). `<Args...>` declares a pack of types, `Args... args` (the last parameter) takes all values after the fixed ones; `where Args : Printable` is required of every one of them:

```
void fn log<Args...>(Args... args) where Args : Printable {
    print("{0}", args.len);                  // how many values (usize, known when compiling)
    foreach (a in args) {             // unrolled: the body once for each value, with its type
        print(" ");
        print("{0}", a);
    }
    println("");
}
void fn both<Args...>(string head, Args... args) where Args : Printable {
    print("{0}", head);
    log(args...);                     // gives all values on
}

log("x =", x, 2.5, true);             // Args = (string, i32, f64, bool), found from the values
log();                                // no values: the loop runs 0 times
```

- The body is checked **once** (like other generic code): inside `foreach` the value has the type `Args`, which can do what the `where` says. A use of `args` other than `foreach (a in args)`, `args.len` and `f(args...)` is an error (the values have different types).
- `args...` must be the only value after the fixed arguments of the call; the function called must be variadic too, and its `where` must be satisfied by the pack's `where`.
- **Ownership**: `Args... args` borrows each value for reading (numbers are copied); `mut Args... args` lends each for changing (call `f(mut a, mut b)`, `foreach (mut a in args) { a = ...; }`, pass on with `f(mut args...)`). `own` packs are not supported yet.
- `break` leaves the whole loop, `continue` goes on with the next value.
- Every list of types gets its own compiled copy (`log<string, i32>`), like other generic code. Explicit type arguments (`log<i32>(...)`) are not supported yet; one pack per function.
- **Methods** can be variadic too, also in traits: `void fn format<Args...>(mut this, const string fmt, Args... args);` (called `out.format("{0}", x)`), and functions without `this` (`string::format("{0}", x)`). An `impl` of a trait gives its functions also to a built-in type, called with the type's name like Rust: `impl Format for string` → `string::format(...)`, `impl Default for i32` → `i32::default()`.
- **Speed**: `print`/`println` write the line into a buffer of their thread, which is kept from line to line (memory is allocated only for the first and for longer lines), and give it to the standard output in one write; numbers are written as digits straight into the buffer.
- This is a **deviation from Rust** (agreed): Rust has no variadic functions (`println!` is a macro there).
- `print`, `println`, `out.format` and `string::format` are written this way in the standard library (`std/console.fl`, `std/fmt.fl`, `std/heap.fl`), with a `const string` format text checked by a `const { }` block (§5.2), so a program can write its own functions like them:

```
pub void fn println<Args...>(const string fmt, Args... args) {
    checkArgs(fmt, args...);   // a `const { }` block for the text and the types of the values: a wrong text is a compile error at the call
    unsafe {
        mut w := own writerNew();
        writeFormat(mut w, fmt, args...);
        writerPrint(own w, true);
    }
}
```

### 16.11 Asking about a type: `if const (T : Trait)`

Generic code may ask whether a type parameter has a trait. The answer is known when compiling, and only the chosen block is compiled for each type:

```
void fn show<T>(T x) {
    if const (T : Printable) { println("{0}", x); }         // here `T` has `Printable`
    else if const (T : Debug) { println("{0:?}", x); }      // here `T` has `Debug`
    else { println("(nothing to show)"); }
}
```

- In the first block the type parameter has the asked traits (`if const (T : A, B)` asks for both) as if they were in the `where`; elsewhere it does not. All blocks are checked once, like other generic code, not again for each type.
- It asks about a type parameter of the function or of its `impl`, also about that of a pack: in `foreach (a in args)` `if const (Args : Debug)` asks about the type of `a`.
- **In a `const { }` block** (§5.2) it checks the types at the call. There `foreach (a in args)` goes through the types of the values; `a` itself cannot be used, the values are known only when the program runs:

```
void fn save<Args...>(Args... args) {
    const {
        foreach (a in args) {
            if const (Args : Hash) { } else { panic("every value must have `Hash`"); }
        }
    }
    ...
}
```

- A failing check is an error at the value in the call, with the type and the trait it lacks. `println` tells this way that `{0}` needs `Printable` and `{0:?}` needs `Debug`.
- The question must be for a trait that types get with `impl` and that has no type arguments and no associated types; `Copy`, `Clone`, `Enum`, `Send`, `Sync`, `Fn`... cannot be asked for (yet).
- It is a **deviation from Rust** (agreed): stable Rust has no such question (only the unfinished `specialization`).

---

### 16.10 Generated code: `#[derive(...)]`

`#[derive(Name, ...)]` before a struct or an enum adds code written by a **generator**, like Rust's derive macros. A generator is an ordinary Flint function, and everybody can write one; std has `Serialize` and `Deserialize` (§17.16).

```
// describe.fl
pub trait Describe { own String fn describe(this); }

// gen.fl
use std::procMacro::{TokenStream, Error, parseStruct};

#[deriveMacro(Describe, attributes(describe))]
pub own TokenStream fn deriveDescribe(TokenStream input) {
    match (expand(input)) {
        Ok(code) => { return code; }
        Err(e) => { return e.toCompileError(); }
    }
}

own Result<TokenStream, Error> fn expand(TokenStream input) {
    s := try parseStruct(input);
    mut body := own TokenStream::new();
    foreach (f in s.fields) {
        body.add(quote { out.append(#(f.name.asStr())); out.append(" "); });
    }
    return Ok(own quote {
        impl ::describe::Describe for #(s.name) {
            own String fn describe(this) {
                mut out := own String::new();
                #(body)
                return out;
            }
        }
    });
}

// main.fl
use describe::Describe;
use gen::Describe;

#[derive(Describe)]
struct Point { i32 x; i32 y; }

void fn main() { println("{0}", Point { x = 1, y = 2 }.describe()); }    // x y
```

- `#[deriveMacro(Name)]` stands before `pub own TokenStream fn f(TokenStream input)`. The program that uses it brings in `Name` with `use`; a trait of the same name can be brought in beside it. The generator gets the tokens of the struct or enum and gives the code to add behind it. It can only add code, it does not change the type.
- It runs in the interpreter while the program is compiled, and may do everything a program can (as in Rust); what it prints goes to stderr. It must be in another file than its uses (an ordinary module is enough, Rust needs a separate crate). A panic in it is an error at the `derive`.
- `attributes(describe)` names the attributes it reads: `#[describe(...)]` on the type, its fields and variants. Another attribute is an error (*"unknown attribute `descibe`"*).
- `std::procMacro` has the tokens (`TokenStream`, `TokenTree`, `Ident`, `Literal`, `Punct`, `Group`, `Span`), `parseStruct`, `parseEnum`, `parseItem` for reading a type (`StructDef`, `EnumDef`, `Field`, `Variant`, `Generics` with the lifetimes and type parameters, `Attribute` with `metas()`), and `Parser` for syntax of one's own. In Rust these are the crates `proc_macro`, `syn` and `quote`.
- `quote { ... }` is a `TokenStream` with the code in the braces. `#(value)` puts in a value: any type with the trait `ToTokens` (tokens, names, texts and numbers as literals, `Option`, `List`). `#` followed by a parenthesis is the only thing with a meaning of its own.
- Names in the added code mean what they mean in the file with the `derive`. For everything else write the path from the start, `::describe::Describe`, `::std::heap::List`; such whole paths work in any code and need no `use`.
- `compileError("text");` in the added code (what `Error.toCompileError()` makes) is an error with that text. Its place, and the place of every other error in the added code, is the place of the token it came from: a field whose type has not the trait is reported at the field.
- **Generators of std** (like Rust's; no `use` needed, a `#![noStd]` program and `--no-heap` have them too, the generators run only while compiling):

| `#[derive(...)]` | Adds |
|---|---|
| `Equatable` | `==`: all fields are equal; enums: the same variant with equal data |
| `Comparable` | `<`...: by the fields in their order, the first difference decides; enums by the order of the variants (one without data by its numbers, as in Rust), then by the data |
| `Hash` | feeds the variant and all fields to the `Hasher`; goes with a derived `==` |
| `Default` | every field gets its default; an enum needs `#[default]` before one variant without data (`} = Unknown;` of §9.4 is something else, it is for casts) |
| `Clone` | a `copy()` of every field. Types without `Drop` have `Clone` by themselves; it is for those with `Drop` |
| `Debug` | the text of `{0:?}`: `Person { id = 1, name = "Eva" }`, `Circle(2.0)`, `Rect { w = 1.0, h = 2.0 }` |

  Every field must have the trait (an error at the field), and `where T : Trait` is added for every type parameter, as in Rust. For a field `&'a T` the value behind it counts. There is no derive for `Printable`: the text for users is written by hand, as `Display` in Rust. A field of a variant may not have the name of a function of the file (a limit of patterns). `Comparable` of two values with NaN gives 0 (`compare` has no "cannot be compared").

## 17. Modules and the standard library

### 17.1 Files are modules

Every `.fl` file is a **module**; a folder groups modules. There are no `mod` declarations and no header files: a declaration is written once, and other files bring it in with `use`.

```
my-game/
    main.fl              the program (the main file, with `main`)
    shapes.fl            module `shapes`
    geometry/
        vector.fl        module `geometry::vector`
```

- Module paths use `::` and start in the **folder of the main file** (the project folder), wherever the file with the `use` is: `use geometry::vector;` means `geometry/vector.fl` also inside `shapes.fl`.
- Paths starting with `std.` name the **standard library** (§17.5).
- The main file is not a module: other files cannot `use` it.
- Modules may use each other (`a.fl` uses `b.fl` and `b.fl` uses `a.fl`); there is no order to keep.

### 17.2 `use`

`use` is written at the top level of a file (usually at its start). It makes names visible **in that file only**.

```
use shapes;                        // the whole module: shapes::Circle, shapes::square(2.0)
use geometry::vector::Vec2;          // one item: then just `Vec2`
use std::math::{min, max};           // several items of one module
use std::math::{max as biggest};     // an item under another name
use std::math as m;                 // a module under a shorter name: m::sqrt(2.0)
```

- After `use shapes;` the items are written with the module name and `::`, like functions of types (§9.3): `shapes::Circle c = ...`, `own shapes::Circle::new(...)`, `shapes::Kind::Round`, `shapes::PI`.
- `use a::b;` loads the module `a/b.fl` if it exists; otherwise it brings in the item `b` of the module `a.fl`.
- A name brought in by `use` cannot be declared in the same file, and two `use` cannot bring in the same name (rename one with `as`). The name of a module (`shapes`, `m`) cannot name a variable in that file.
- A local variable or parameter hides a name brought in by `use`.
- `use std::math::*;` brings in every `pub` name of the module (also the names it passes on). A file's own declarations and its other `use` win over names of `*`.
- `pub use` passes names on: `geo.fl` with `pub use geo::shapes::{Point, len as size};` and `pub use geo::units::*;` lets other files write `use geo::Point;`, `use geo::*;` or `geo::size(p)`. A private item stays private. `pub use` of a whole module (`pub use geo::shapes;`) and `pub use c "..."` are not supported.
- **Unused `use`**: a name that nothing in the file needs is a warning (*"unused `use`: `std::fs`"*), like Rust's `unused_imports`; the program still runs. `flint check` and `flint run` show the warnings of all files of the project, the editor those of the open file; `std` is left out.
  - A trait counts as used when the file calls one of its methods, also when it does not write its name, as in Rust. (Flint finds the method without the `use` too.)
  - Names in the code that a `#[derive(...)]` adds count, and so does the generator.
  - `pub use` is for other files, so it is never reported.
  - `use` also brings the file into the program, like Rust's `mod`. When nothing else brings it and it does something without being named (an `impl` for a type from elsewhere whose method is called, a function exported to C, `#[panicHandler]`, tests), the `use` is needed.
  - `flint run` and `flint build` leave the tests out (§18.6), so there a `use` only for tests is reported, as in Rust. Write `#[cfg(test)]` before it (§5.6); the warning says so.
- **The prelude**: every file sees the names of `std::prelude` (`std/prelude.fl`) as if it started with `use std::prelude::*;`. It is ordinary Flint: `pub use std::core::*;` (`std/core.fl`: the traits, `drop`, `WriteFormat`, `Ordering`...), `pub use std::heap::{String, Format};` and `pub use std::console::{print, println, eprint, eprintln};`. With `--no-heap` the prelude is `std::preludeNoHeap` (`std::core` and `print`/`println`, no `String`/`string::format`); in a `#![noStd]` module it is `std::core` (no printing).

### 17.3 `pub`

Everything is **private to its file** unless it is marked `pub`:

```
pub struct Circle {            // other files may use the type ...
    Vec2 middle;               // ... but not these fields
    f64 radius;
}

pub struct Rect {
    pub Vec2 size;             // a pub field: read, changed and set from other files
}

impl Circle {
    pub own Circle fn new(Vec2 middle, f64 radius) {   // callable from other files
        return Circle { middle = middle, radius = radius };
    }
    f64 fn secret(this) { return this.radius; }         // only in this file
}

pub i32 fn area(...) { ... }
pub enum Kind { Round, Square }   // its variants are public with it
pub trait Shape { ... }           // its methods are public with it
pub type Score = i32;
pub const f64 PI = 3.14159;
i32 fn helper() { ... }           // private
```

- `pub` goes before top-level declarations (functions, structs, enums, traits, type aliases, globals), before struct fields and before methods of `impl Type`.
- A struct with a private field cannot be created with `Name { ... }` in another file; it is created by a `pub` function of its type (like `Circle::new`).
- Methods of a trait (`impl Printable for Vec2`) are public with the trait; `pub` is not written there. `pub` is not written on `impl` itself.
- Methods (`impl Type`) can only be added in the file where the type is declared. `impl Trait for Type` may be written in any file.
- Errors name the item and the file: `field 'radius' of 'shapes::Circle' is private` – `mark it pub in shapes.fl`.

### 17.4 Names in messages

Inside the compiler an item of a module has its full name: `shapes::Circle`, `std::math::max`. Error messages use it, so it is always clear which file a name comes from.

### 17.5 The standard library `std`

The standard library is a folder `std/` of ordinary `.fl` files, written in Flint. The compiler finds it in the environment variable `FLINT_STD`, or as a folder `std` next to the `flint` program or in one of the folders above it (so `target/debug/flint` finds the `std` of its project).

Basic functions stay **built in** and need no `use`: `panic`, `toString`, `T::parse`, `Result`, `Option`, `copy`. Through the prelude `std::prelude` (§17.2) every file sees the built-in traits, `print`/`println` (`std::console`), `out.format` (trait `WriteFormat` of `std::fmt`), the type `String` and `string::format` (trait `Format`) of `std::heap` (§4.5; not with `--no-heap`) and the function `drop(own x)` of `std::mem` (`std/mem.fl`, ends a value now, §16.7). A file that declares its own `drop`, `String`, `println`... uses that one.

`std::math` (`std/math.fl`):

| Item | Meaning |
|---|---|
| `PI`, `E` | constants (`const f64`) |

All functions of `std::math` are `const fn`, so they can be used in `const` and `static` values.

| Function | Meaning |
|---|---|
| `max(a, b)`, `min(a, b)` | the larger / smaller value, for every `Comparable` type |
| `clamp(x, lo, hi)` | `x` kept between `lo` and `hi` (`Comparable`) |
| `abs(i32)`, `abs64(i64)`, `absF(f64)` | absolute value |
| `sign(i32)` | -1, 0 or 1 |
| `pow(i64 base, i32 exp)` | integer power |
| `gcd(i64, i64)` | greatest common divisor |
| `sqrt(f64)` | square root |

`std::heapless` (`std/heapless.fl`): `List<T, N>`, `Set<E>`, `String<N>` without the heap, section 17.6. `std::heap` (`std/heap.fl`): `Box<T>`, `List<T>`, `String` on the heap, section 17.7. `std::sync` (`std/sync.fl`): `Atomic<T>`, `Mutex<T>`, `OnceLock<T>`, `LazyLock<T>`, values that can change in a `static`, `Arc<T>` and `Condvar`, section 17.8. `std::thread` (`std/thread.fl`): `spawn`, `JoinHandle`, and `std::sync::mpsc`: channels, section 17.9. `std::panic` (`std/panic.fl`): `catchUnwind`, section 14.4. (The old `std::collections` gives an error that says where its types went.)

**Terminal, time, random numbers** (for console programs and games):

| Module | Functions |
|---|---|
| `std::term` | `start()` (keys without Enter and without echo, cursor hidden; on Windows ANSI colors and UTF-8 on), `stop()` (also done when the program ends, after an error or Ctrl+C), `readKey()` → `Key` (never waits: `Key::None`, `Up`, `Down`, `Left`, `Right`, `Enter`, `Escape`, `Space`, `Backspace`, `Tab`, `Char(u8)`), `clear()`, `moveTo(col, row)` (from 0), `write(text)` (no new line), `flush()`, `color(fg, bg)` with `Color::Default`, `Black` … `White`, `Gray`, `BrightRed` … `BrightWhite`, `resetColor()`, `showCursor(bool)` |
| `std::time` | `sleep(ms)`, `now()` → `i64` milliseconds of a clock that never goes back; `Duration`, `SystemTime`, `UNIX_EPOCH` (§17.12) |
| `std::hash` | `Hash`, `Hasher`, `DefaultHasher` (SipHash-1-3, like Rust) (§17.13) |
| `std::env` | `args()`, `var(name)`, `vars()`, `setVar`, `removeVar`; `std::env::consts`: `OS` (§17.11) |
| `std::net` | `TcpStream`, `TcpListener`, `UdpSocket`, IP and socket addresses (§17.15) |
| `std::random` | `below(n)` → `0 .. n-1`, `between(lo, hi)` (both included), `chance()` → `bool`, `seed(i64)` (the same numbers every run; without it the numbers start from the clock). Park–Miller, written in Flint; not for cryptography |

`std::term` and `std::time` are thin Flint functions over **runtime functions**: the standard library declares them as `extern "C" … fn flint_term_…;` and calls them in `unsafe`, so user code needs no `unsafe`. Native programs get them from the C runtime (`flint_rt.c`: termios on Linux/macOS, `_kbhit`/`_getch`/`Sleep` and VT mode on Windows), the interpreter has the same functions in Rust. Only C functions declared in `std` may take `string` (C gets `const char *p, int64_t n`).

**Threads in the runtime** (the base of `std::thread`, §17.9): the C runtime has `u64 flint_thread_spawn(start, arg)` (starts an OS thread that calls `start(arg)`; 0 when it could not start), `flint_thread_join(handle)` (waits until the thread ends, then frees the handle), `flint_thread_detach(handle)` (the thread runs on by itself, frees the handle), `flint_thread_yield()`, `flint_thread_id()`, `flint_thread_panicking()` (whether the thread is cleaning up after a panic) and, for waiting, `flint_thread_wait(p, expected, ms)` (sleeps while the `u32` at `p` is `expected`, `ms < 0`: without a limit) and `flint_thread_wake(p, all)` (WaitOnAddress on Windows, futex on Linux, `__ulock` on macOS); pthreads on Linux/macOS (programs are linked with `-pthread`), `CreateThread` on Windows. Like every C function anyone can declare and call them, with an `extern "C"` start function (§18.2). The interpreter has all of these too, for every program that declares them. **Where the text of a thread goes:** `flint_capture_new()` makes a capture, `flint_capture_set(c)` sends what this thread prints (`print`, `eprint`, messages of panics) into it instead of the standard output and gives the capture set before (null: none; setting null ends it), threads started from then on write there too, `flint_capture_text(c, buf, cap)` copies the text and gives its length, `flint_capture_free(c)` frees it. `flint test` uses these functions, and any program may.

```
extern "C" u64 fn flint_thread_spawn(extern "C" void fn(*mut void) start, *mut void arg);
extern "C" void fn flint_thread_join(u64 handle);

static Atomic<i32> HITS = own Atomic::new(0);

extern "C" void fn work(*mut void arg) { HITS += 1; }

void fn main() {
    unsafe {
        h := flint_thread_spawn(work, ptr::nullMut());
        flint_thread_join(h);
    }
    println("{0}", HITS.load(Ordering::SeqCst));     // 1
}
```

### 17.6 Types without the heap: `std::heapless`

```
use std::heapless::{List, Set, String};
```

These types are ordinary Flint code (`std/heapless.fl`) stored **inline**, like an array: on the stack, in a struct or in a global. Nothing is allocated, nothing grows – usable on the smallest devices and with `--no-heap` (like Rust's `heapless`). `std::heap` (§17.7) has types with the **same names and methods** that grow on the heap, so switching a program between them means changing the `use` and the types' capacity arguments.

**`List<T, N>`** – at most `N` values of type `T`; the length changes, the capacity never does. Inside it is a `MaybeUninit<T[N]>` (§15.7) and a count: only the values in use are ever copied or cleaned up.

```
mut List<i32, 16> temps = own List::new();       // empty (a new value, so `own`)
list := own List<i32, 8>::of([3, 1, 4]);          // with copies of the values
temps.push(21);                                  // a full list stops the program (panic)
match (temps.tryPush(5)) { Ok(_) => { } Err(v) => { println("full"); } }   // or gives the value back
temps[0] = 22; temps[$] += 1;                    // like an array; index checked against the length
println("{0}", temps.len());                              // the number of values
foreach (mut t in temps) { t -= 20; }
println("{0}", total(temps));                             // passed where `i32[]` is expected
part := temps[1..$];                             // a slice
```

| Function | Meaning |
|---|---|
| `List<T, N>::new()`, `List<T, N>::of(T[] values)` | an empty list / a list with copies of the values (more than `N` values: panic). Both give a new value: `own` |
| `len()`, `capacity()`, `isEmpty()`, `isFull()` | sizes |
| `push(own T v)` | adds at the end; a full list: panic |
| `tryPush(own T v)` → `Result<void, T>` | adds at the end; when full, `v` comes back in `Err` |
| `pop()` → `Option<T>` | takes the last value out |
| `insert(i32 i, own T v)`, `tryInsert(i32 i, own T v)` → `Result<void, T>` | puts `v` at `i` (0 to `len()`), the rest move on; full: panic / `Err(v)` |
| `remove(i32 i)` → `T` | takes the value at `i` out, the rest move back (index outside: panic) |
| `clear()` | removes all values |
| `first()`, `get(i)`, `get(a..b)`, `swap(a, b)`, `reverse()`, `contains(v)`… | the methods of slices (§16.7), through `Deref` |
| `l[i]`, `l[$]`, `l[a..b]`, `foreach`, `T[]` | through `Sliceable` (§16.7) |

A list is a move type (like a struct): `b := a` borrows, `own a` gives it away, `own a.copy()` copies it. It can be printed (`[1, 2, 3]`) and compared with `==` when `T` can.

**`Set<E>`** – a set of variants of an enum without data (`E : Enum`), stored as the bits of one `u64` like a Pascal `set of`: at most 64 variants. It is a copy type.

```
enum Day { Mon, Tue, Wed, Thu, Fri, Sat, Sun }
weekend := Set::of([Day::Sat, Day::Sun]);          // Set<Day>
mut Set<Day> gym = Set::new();
gym.add(Day::Mon);
println("{0}", weekend.has(Day::Sun));                    // true
println("{0}", weekend.complement());                    // {Mon, Tue, Wed, Thu, Fri}
foreach (d in gym.union(weekend)) { println("{0}", d); }  // in declaration order
```

| Function | Meaning |
|---|---|
| `Set<E>::new()`, `Set<E>::all()`, `Set::of(E[] values)` | empty / every variant / these variants |
| `add(E)`, `remove(E)`, `has(E)` | change and ask |
| `count()`, `isEmpty()` | number of variants in the set |
| `union(s)`, `intersect(s)`, `without(s)`, `complement()`, `isSubsetOf(s)` | set operations (new sets) |
| `foreach (v in set)`, `print`, `==` | through `Iterable`, `Printable` (`{Sat, Sun}`), `Equatable` |

**`String<N>`** – text of at most `N` bytes (UTF-8), stored inline as `u8[N]` and a length. It is a move type like a struct.

```
mut String<16> name = own String::from("Jan");   // longer text than N: panic (`tryFrom` gives a Result)
name.append("ek");                               // does not fit: panic
println("{0}", name.tryAppend("...").isErr());            // or a Result, nothing changed
greet(name);                                     // lent where a `string` is read
```

| Function | Meaning |
|---|---|
| `String<N>::new()`, `String<N>::from(string)`, `String<N>::tryFrom(string)` → `Result<String<N>, string>` | empty / with a copy of the text |
| `append(string)`, `tryAppend(string)` → `Result<void, string>` | adds text at the end |
| `len()`, `capacity()`, `isEmpty()`, `isFull()`, `clear()` | sizes in bytes; remove the text |
| `print`, `==`, `string::format` | `Printable`, `Equatable` |

### 17.7 The heap: `std::heap`

```
use std::heap::{Box, List};     // `String` is imported into every file already
```

The language itself has no `new` and never allocates by itself (like Rust): data on the heap comes from these library types. They are ordinary Flint over `std::alloc` (§15.10), so a program can write others like them. Every heap value has exactly one owner, follows the normal rules of ownership and borrowing (§6, §7), and its memory is **freed automatically when the owner ends** (trait `Drop`, §16.7) – no garbage collector, no `free`, no leaks in safe code.

**Turning the heap off.** `flint run --no-heap` / `flint check --no-heap` (VS Code: setting `flint.noHeap`) makes `use std::heap` an error and `String` is not imported, so `toString()`, `string::format` and `+` on text are errors too (§4.5); a program for a device without a heap cannot use it by mistake. `std::heapless` (§17.6) is always available. **[OPEN]** later a setting in a project file.

**`Box<T>`** – one value on the heap. Needed for recursive types:

```
enum Expr {
    Num(i32),
    Add(Box<Expr>, Box<Expr>),
}
e := Expr::Add(own Box::new(Expr::Num(2)), own Box::new(Expr::Num(3)));
i32 fn eval(Expr e) {
    match (e) {
        Expr::Num(n) => { return n; }
        Expr::Add(a, b) => { return eval(a.get()) + eval(b.get()); }
    }
}
```

| Function | Meaning |
|---|---|
| `Box<T>::new(own T v)`, `Box<T>::tryNew(own T v)` → `Result<Box<T>, T>` | moves `v` to the heap (a full heap: panic / `Err(v)`) |
| `get()` → `T` (borrow), `getMut()` → `&mut T` | the value: `b.get().x`, `v := b.getMut(); v.x = 5;`, `*b.getMut() = own v;` |
| `set(own T v)` | puts a new value in, the old one is cleaned up |
| `take()` (`own this`) → `T` | takes the value out, frees the memory |
| `print`, `==`, `own b.copy()` | when `T` is `Printable` / `Equatable` / `Clone`; a copy gets its own heap memory |

Fields and methods of the value can be used directly on the `Box` (automatic dereference, §16.7): `b.x`, `b.x = 5`, `b.heal(3)`. `get()` / `getMut()` give the whole value (e.g. to pass it to a function).

**`List<T>`** – a list that grows on the heap (Rust's `Vec`). It has the methods of the heapless `List<T, N>` (§17.6) – `push` and `insert` only stop the program when the heap is full – plus `withCapacity(n)`; `capacity()` grows (4, 8, 16, ...). `new()` allocates nothing until the first value; it is a `const fn`, so `static Mutex<List<i32>> LOG = own Mutex::new(own List<i32>::new());` works (also in the interpreter). While a part of the list is borrowed (`s := l[0..1]`), the list cannot be changed – growing would move its values.

More `List` methods (like Rust's `Vec`): `swapRemove(i)` (the last value takes its place, fast), `truncate(len)`, `extend(own items)` (adds everything that can be walked: an iterator, a range, another list; it makes room at once), `extendFromSlice(s)` (adds copies of the elements of a slice), `intoIter()` (`own this`, the values one by one), `drain(range)` (takes a part of the list out and gives its values; the list is locked while the `drain` lives, and the whole part goes away even when the loop ends early). `==` compares a list with a list, a slice or an array (`list == [1, 2]`). The methods of slices (`first()`, `get(i)`, `get(a..b)`, `swap(a, b)`, `reverse()`, `contains(v)`…, §16.7) work through `impl Deref for List<T>` with `Target = T[]`.

**`HashMap<K, V>`** and **`HashSet<T>`** – like Rust's (`use std::heap::{HashMap, HashSet};`). Keys need `Hash` and `Equatable` (§17.13). Values are kept one after another and a table finds them (open addressing; every map gets its own hash keys).

| `HashMap<K, V>` | Meaning |
|---|---|
| `new()`, `withCapacity(n)`, `len()`, `isEmpty()`, `clear()` | |
| `insert(own K key, own V value)` → `own Option<V>` | the old value of the key, or `None` |
| `get(key)` → `Option<V>`, `getMut(key)` → `Option<&mut V>` | a borrow of the value |
| `containsKey(key)`, `remove(key)` → `own Option<V>`, `removeEntry(key)` → `own Option<KeyValue<K, V>>` | |
| `getOrInsert(own K key, own V value)` → `mut V` | the value; `value` is put in first when the key is missing |
| `entry(own K key)` → `own Entry<K, V>` | the place of the key, below |
| `map[key]` | the value; a missing key panics; `key` is any `Q` with `K : Borrow<Q>` (`ages["Bob"]`) |
| `foreach (e in map)` | `e.key()`, `e.value` (a `KeyValue<K, V>`) |
| `print`, `==` | `{Bob: 31, Ann: 27}`; equal keys with equal values |

`HashSet<T>`: `new()`, `withCapacity(n)`, `len()`, `isEmpty()`, `clear()`, `insert(own T v)` → `bool` (`false` when it was there; the set keeps the old one), `contains(v)`, `get(v)` → `Option<T>`, `remove(v)` → `bool`, `take(v)` → `own Option<T>`, `foreach`, `print` (`{a, b}`), `==`.

Lookups take any `Q` the key can be borrowed as (trait `Borrow<Q>` of std::core, like Rust): `ages.get("Bob")` works on a `HashMap<String, i32>` because `String` has `Borrow<string>` and hashes like its text; every type is a `Borrow` of itself. Differences from Rust: no own hasher type parameter (`HashMap<K, V, S>`), the hash keys do not come from the system, iteration gives `KeyValue` instead of `(&K, &V)`.

`map.entry(key)` (like Rust) finds the key once; the map stays lent for changing while the entry is used. `Entry<K, V>` is `Occupied(OccupiedEntry)` or `Vacant(VacantEntry)`:

| | |
|---|---|
| `Entry` | `key()`, `orInsert(own V v)` → `&'a mut V`, `orDefault()` (with `V : Default`), `orInsertWith(make)` (`own V fn()`), `orInsertWithKey(make)` (`own V fn(K)`), `andModify(change)` (`void fn(mut V)`) → `own Entry` |
| `OccupiedEntry` | `key()`, `get()`, `getMut()` → `&mut V`, `intoMut()` → `&'a mut V`, `insert(own V v)` → `own V` (the old one), `remove()` → `own V`, `removeEntry()` → `own KeyValue<K, V>` |
| `VacantEntry` | `key()`, `intoKey()` → `own K`, `insert(own V v)` → `&'a mut V` |

```
s := mut stats.entry(own name.copy()).orInsertWith(newStat);   // a struct value: change it through `s`
s.count += 1;
*counts.entry(own word.copy()).orInsert(0) += 1;               // a number: through `*`
counts.entry(own word.copy()).andModify(inc).orInsert(1);      // `void fn inc(mut i32 n) { n += 1; }`
```

Differences from Rust: `removeEntry` gives a `KeyValue` instead of `(K, V)`.

**`String`** – text that grows on the heap (Rust's `String`): `String::new()` (allocates nothing, `const fn`), `String::withCapacity(n)`, `String::from(text)`, `append(text)`, `tryAppend(text)` → `Result<void, string>`, `len()` (bytes), `capacity()`, `isEmpty()`, `clear()`, `print`, `==`, `own s.copy()`. `String::fromUtf8(bytes)` → `Result<String, Utf8Error>` checks UTF-8 (`e.validUpTo()`, like Rust).

**`string` and `String`** (§4.5). The built-in `string` is text that is only read (literals, borrowed text), `String` is own text. A `String` can be passed to every **read-only** `string` parameter (`void fn greet(string name)` takes `"Eva"`, a `String` and a `String<16>`), so functions should take `string`. New text (`toString()`, `string::format`, `+`) is always a `String`.

**Out of memory** stops the program with a panic (like Rust). The `try...` functions (`Box::tryNew`, `tryPush`, `tryInsert`, `tryAppend`) give a `Result` instead.

**In the interpreter** the heap is simulated: a heap block is a place holding the values, and the interpreter counts allocations. When the program ends, blocks that were never freed are reported (`warning: memory leak: ...` on stderr; safe code never leaks).

```
flint run --heap-stats file.fl        prints allocations, frees, grows and the most bytes in use
flint run --heap-limit 4096 file.fl   at most 4096 bytes (estimated sizes) – to test running out of memory
flint run --no-heap file.fl           std::heap cannot be used
```

### 17.8 Values shared safely: `std::sync`

```
use std::sync::{Atomic, Ordering, Mutex, OnceLock, LazyLock};
```

A non-`mut` `static` cannot be changed, and a `static mut` only in `unsafe` (§5.3), because an interrupt handler or a thread can use it at the same moment. The types of `std::sync` can be changed **through a read-only borrow** (interior mutability, like Rust): their methods take `this`, and they make sure every change is safe. So they can sit in a plain `static` and be changed without `unsafe`:

```
static Atomic<u32> TICKS = own Atomic::new(0);
static Mutex<List<i32, 16>> LOG = own Mutex::new(own List<i32, 16>::new());
static OnceLock<Config> CONFIG = own OnceLock::new();

void fn onTimer() { TICKS++; }
```

The library is **the same for every processor**. The native compiler turns atomic operations into LLVM atomic instructions; LLVM picks the processor's own instruction (x86 `lock xadd`, ARM `ldrex/strex`, RISC-V `amoadd`) or a call of an `__atomic_*` function where the processor has none (on an OS they come from `compiler-rt` / `libatomic`). Every method takes the memory order as its last parameter, like Rust (below); the operators always use `SeqCst` (sequentially consistent), the simplest and safest one.

**`Atomic<T>`** – one value always read and changed as a whole, without a lock (like C++ `std::atomic<T>`, one generic type). `T` must be `Copy`.

| Method | Meaning |
|---|---|
| `Atomic::new(v)` | a new value (`const fn`, so it can be the value of a `static`) |
| `load(o)`, `store(v, o)` | read, write |
| `swap(v, o)` → old value | write and give back the old value |
| `compareExchange(expected, desired, o)` → `Result<T, T>` | writes `desired` only if the value is `expected` (bit by bit): `Ok(old)`, else `Err(current)` |
| `fetchAdd(v, o)`, `fetchSub(v, o)` → old value | numbers only (`impl<T> Atomic<T> where T : Copy, Add<T>, Sub<T>`); integers wrap around |
| `fetchAnd(v, o)`, `fetchOr(v, o)`, `fetchXor(v, o)` → old value | integers and `bool` only (`where T : Copy, BitAnd<T>, BitOr<T>, BitXor<T>`) |
| `isLockFree()` | `true` for a number (up to 64 bits), `bool`, pointer or enum without data; other `T` (e.g. a `copy struct`) are changed under a short internal lock of the runtime |

**Used like a plain value** (like C++): `Atomic` implements `Get`, `Set`, `AddAssign`, `SubAssign`, `BitAndAssign`, `BitOrAssign`, `BitXorAssign` (each with `SeqCst`) and `OneAccessPerStatement` (§16.7), so `x := c`, `println("{0}", c)`, `c = 5`, `c += n`, `c -= n`, `c &= m`, `c |= m`, `c ^= m`, `c++;`, `c--;` are each one atomic operation, and the same `Atomic` twice in one statement (`c = c + 1`, `c += c`) is an error: another thread or interrupt could change it in between (the classic C++ trap). `*=`, `/=`, `%=`, `<<=`, `>>=` are not available (no `MulAssign`, `ShlAssign`...); use `compareExchange` for them.

**Memory order.** Like in Rust, every method except `isLockFree` has a last parameter `Ordering order` (`use std::sync::{Atomic, Ordering};`); it is an ordinary parameter, there is no default. The operators (`x := c`, `c = 5`, `c += 1`, `c++`) always use `SeqCst`; for another order call the method.

```
DATA.store(42, Ordering::Relaxed);
READY.store(true, Ordering::Release);       // what was written before is published
if (READY.load(Ordering::Acquire)) { ... }   // sees everything written before the Release
```

| `Ordering` | Allowed in |
|---|---|
| `Relaxed` | all |
| `Acquire` | `load`, `swap`, `compareExchange`, `fetch...` (not `store`) |
| `Release` | `store`, `swap`, `compareExchange`, `fetch...` (not `load`) |
| `AcqRel` | `swap`, `compareExchange`, `fetch...` |
| `SeqCst` (default) | all |

In the native program an order written out at the atomic function becomes that LLVM order; a computed one (the parameter `order` inside `Atomic`'s methods) picks one of the five instructions at run time, which the optimizer reduces to one when the order is known at the call. A load with `Release`/`AcqRel` and a store with `Acquire`/`AcqRel` are done as `SeqCst` (Rust panics). **[OPEN]** A compile error for such a combination written out, like Rust's `invalid_atomic_ordering`. For a failed `compareExchange` the order is the read part of the given one (`AcqRel` → `Acquire`, `Release` → `Relaxed`), as in C++. The interpreter runs one thread, so there the order changes nothing. 

**`Mutex<T>`** – a value only one part of the program uses at a time: for values that are not `Copy` (`List`, `String`, structs) and for changes of several steps that must happen together. It is pure library, there is no `lock` keyword:

```
void fn log(i32 x) {
    mut g := own LOG.lock().unwrap();     // locks; g is the guard
    g.push(x);                            // automatic dereference to the List inside
    if (g.len() > 10) { return; }
}                                         // g ends: unlocked (also at return, break, try, panic)
```

| Method | Meaning |
|---|---|
| `Mutex::new(own v)` | a new one, open (`const fn`) |
| `lock()` → `Result<MutexGuard<T>, PoisonError<MutexGuard<T>>>` | waits until it is open and locks it |
| `tryLock()` → `Result<MutexGuard<T>, TryLockError<MutexGuard<T>>>` | does not wait: `WouldBlock` when it is locked, `Poisoned(e)` |
| `isLocked()`, `isPoisoned()` | how it is right now |
| `clearPoison()` | the value is in order again |
| `intoInner()` → `Result<T, PoisonError<T>>` | the value itself; the `Mutex` is used up |

- Through the guard `.field` / `.method()` reach the value (§16.7), `*g` is the whole value (`*COUNT.lock().unwrap() += 1;`); changes need a `mut` guard variable. The lock opens when the guard ends (its `Drop`).
- The guard borrows its `Mutex`: while it lives, the `Mutex` cannot be changed or given away, and a function cannot return a guard of its own local `Mutex`. A guard and a `Mutex` cannot be copied, and a guard stays in its thread (it is not `Send`).
- **Poisoning** (like Rust): when a thread panics while it holds the guard, the value may be half changed. From then on `lock()` gives `Err`, so `.unwrap()` panics in the other threads too, instead of using a broken value. `e.intoInner()` gives the guard all the same.
- A thread that locks a `Mutex` it already holds would wait forever; it panics instead (Rust leaves open which of the two happens). In the interpreter this holds for every wait that nobody can end: when all threads of the program wait without a time limit, one of them panics (a native program would hang).

**`Condvar`** – waiting until another thread changes something in a `Mutex` (like Rust's). `wait` opens the lock, sleeps, and locks it again when it is woken:

```
static Mutex<bool> READY = own Mutex::new(false);
static Condvar CHANGED = own Condvar::new();

// one thread                                // the other one
*READY.lock().unwrap() = true;               mut g := own READY.lock().unwrap();
CHANGED.notifyOne();                         while (!*g) { g = own CHANGED.wait(own g).unwrap(); }
```

| Method | Meaning |
|---|---|
| `wait(own g)` | sleeps until it is woken; it may also wake by itself, so the condition is checked in a loop |
| `waitWhile(own g, f)` | that loop: waits as long as `f(mut value)` is `true` |
| `waitTimeout(own g, time)` | at most `time`; gives `(guard, bool)`, `true`: the time ran out |
| `notifyOne()`, `notifyAll()` | wakes one / all that wait |

It is made of an `Atomic<u32>` and the functions `sync::waitWhile(a, value)`, `sync::waitWhileFor(a, value, time)`, `sync::wakeOne(a)`, `sync::wakeAll(a)`, which put a thread to sleep while an `Atomic<u32>` has a value. A program can make its own locks from them, the same way as `Mutex`.

**`Arc<T>`** – one value on the heap with several owners, also in several threads (like Rust's). `a.copy()` gives another owner, not another value; the value ends with the last of them. The owners only read it (automatic dereference, `*a`), so what they are to change goes inside a `Mutex` or an `Atomic`: `Arc<Mutex<T>>`.

| Method | Meaning |
|---|---|
| `Arc::new(own v)`, `a.copy()` | the first owner, another one |
| `strongCount()`, `ptrEq(b)` | how many owners there are, whether both own the same value |
| `getMut()` → `Option<&mut T>`, `tryUnwrap()` → `Result<T, Arc<T>>` | the value for changing / the value itself, when this is the only owner |

`Arc` needs the heap, so with `--no-heap` `std::sync` is without it. (A `pub use` of something from `std::heap` is left out when the heap is off, in every module.) Rust's `Weak` is not there yet.

**`OnceLock<T>`** – a value set once while the program runs and then only read (configuration loaded at start, a table computed on first use):

| Method | Meaning |
|---|---|
| `OnceLock::new()` | empty (`const fn`) |
| `getOrInit(init)` | the value; the first call sets it to what `init` (a function `own T fn()`) returns, so `init` runs only once |
| `set(own v)` → `Result<void, T>` | sets it; when it was already set, `v` comes back in `Err` |
| `get()` | the value (a borrow); stops the program when it was not set yet |
| `isSet()` | whether it was set |

Other threads that call `getOrInit` in the meantime wait for the value. When `init` panics, the value stays unset and the next call tries again.

**`LazyLock<T>`** – a value made on first use by a function given at the start (like Rust's `LazyLock`). It is used directly through automatic dereference (§16.7): `.field`, `.method()`, `[ ]` and `*x` reach the value, and the first of them calls the function.

```
own Config fn loadConfig() { ... }
static LazyLock<Config> CONFIG = own LazyLock::new(loadConfig);

println("{0}", CONFIG.level);            // loadConfig() runs here, only once
c := *CONFIG;                   // a borrow of the value
x := TABLE[3];                  // `[ ]` reaches the array inside too
```

| Method | Meaning |
|---|---|
| `LazyLock::new(init)` | `init` is a function `own T fn()` (a named function; a lambda cannot be the value of a global yet); `const fn` |
| `force()` | the value; the first call makes it (what `*x` and `.field` do) |
| `isInit()` | whether the value was already made |

- When the function that makes the value uses the same `LazyLock` (directly or through other functions), it panics (it would wait forever). Other threads wait until the value is made. When the function panics, the `LazyLock` stays unusable: every later use panics too (like Rust).
- `OnceLock` is for a value set from outside (`set`, or a different `init` at each place with `getOrInit`); `LazyLock` always has its own function.

**Plain Flint.** All these types are written in Flint (`std/sync.fl`) without any rights a program lacks: they have `impl InnerMut` (§16.7), change their data inside `unsafe` through a pointer, and `Atomic<T>` calls the atomic functions of `std::core` (`atomicLoad`, `atomicStore`, `atomicSwap`, `atomicCompareExchange`, `atomicAdd`, `atomicSub`, `atomicAnd`, `atomicOr`, `atomicXor`, `atomicIsLockFree`; each takes a pointer and, except the last, an `Ordering`). These functions are the only part the compiler provides (declared `extern` without `"C"`, which only the standard library may do); anyone can call them inside `unsafe`. `Ordering` is defined in `std::core` (so every file sees it) and `std::sync` passes it on.

**Rules.** A `const` of these types (or of a struct holding one) is an error: every use of a `const` is a new copy, so a change would be lost; use `static`. They cannot be copied with `.copy()`. Both rules come from `InnerMut`, not from the names of the types. A `static` holding them is never cleaned up (like in Rust), also heap memory inside it (no leak warning).

### 17.9 Threads: `std::thread`

```
use std::sync::{Arc, Mutex};
use std::thread;

void fn main() {
    total := own Arc::new(own Mutex::new(0));
    mine := own total.copy();
    h := own thread::spawn(move i32 fn() => {      // runs in a new thread of the system
        *mine.lock().unwrap() += 5;
        return 42;
    });
    println("{0}", h.join().unwrap());             // waits until it ends: 42
    println("{0}", *total.lock().unwrap());        // 5
}
```

| | |
|---|---|
| `thread::spawn(own f)` → `JoinHandle<T>` | starts the closure or function `own T fn()` in a new thread; panics when the system cannot start one |
| `h.join()` → `Result<T, PanicError>` | waits until the thread ends (`own this`): `Ok` with the result of `f`, `Err` when it panicked |
| `h.isFinished()` | whether it has already ended |
| `thread::yieldNow()`, `thread::panicking()` | lets other threads run / whether this thread is cleaning up after a panic |

- `spawn` is `own JoinHandle<T> fn spawn<T, F>(own F f) where F : own T FnOnce(), Send, 'static where T : Send, 'static`. The thread may run longer than the function that started it, so the closure must not borrow local variables: `move` gives them to it (§8.4), and what several threads use goes into an `Arc` or a `static`. What is not `Send` cannot get into a thread.
- **A panic ends only its own thread** (like Rust): the message is printed, the thread cleans up what it owns, and `join()` gives `Err(e)` with `e.message()`. The other threads go on.
- A `JoinHandle` dropped without `join()` lets the thread run on by itself; when `main` ends the program ends, also its other threads.
- Plain Flint (`std/thread.fl`) over the runtime's `flint_thread_*` functions (§17.5), with an `extern "C"` start function (§18.2); nothing in it is reserved for the standard library.
- **In the interpreter** (`flint run --interp`) threads work the same, with the same results. They are threads of the system too, but they take turns: only one runs at a time, and it lets another one in after some statements and whenever it waits (`sleep`, `join`, a lock, a file, the network). So they do not make a calculation faster there. Scoped threads (Rust's `thread::scope`) come later.

**Channels: `std::sync::mpsc`** (like Rust's: many senders, one receiver). A value that is sent belongs to the receiver:

```
use std::sync::mpsc;

tx, rx := own mpsc::channel<String>();
tx2 := own tx.copy();                              // another sender of the same channel
a := own thread::spawn(move void fn() => { tx.send(own String::from("a")).unwrap(); });
b := own thread::spawn(move void fn() => { tx2.send(own String::from("b")).unwrap(); });
foreach (msg in rx) { println("{0}", msg); }       // ends when all senders are gone
```

| Method | Meaning |
|---|---|
| `tx.send(own v)` → `Result<void, SendError<T>>` | never waits; when the receiver is gone `Err(e)`, and `e.intoInner()` gives the value back |
| `rx.recv()` → `Result<T, RecvError>` | waits for the next value; `Err` when there is none and all senders are gone |
| `rx.tryRecv()` → `Result<T, TryRecvError>` | does not wait: `Empty` or `Disconnected` |
| `rx.recvTimeout(time)` → `Result<T, RecvTimeoutError>` | waits at most `time`: `Timeout` or `Disconnected` |

The receiver cannot be copied, and only one thread at a time may use it (it is `Send`, not `Sync`). Channels are plain Flint too (`std/sync/mpsc.fl`): an `Arc` with a `Mutex` and a `Condvar`.

### 17.10 Checking files in an editor

`flint check` of a file inside a project (a folder with `main.fl` above it) checks the whole program, so a module is checked with the names it uses. A file with `pub` items and no `main` can also be checked on its own. For editors, `flint check --json --path file.fl -` reads the text of the file from stdin; an error in another file is shown at the `use` that leads to it.

### 17.11 Files and folders: `std::fs`, `std::io`, `std::path`

Like Rust's modules of the same names, written in Flint over runtime functions `flint_fs_*` (§17.5; POSIX on Linux/macOS, the `…W` functions with UTF-16 paths on Windows; in the interpreter Rust's `std::fs`). They need the heap and an operating system (`--no-heap` gives an error at `use std::fs`).

```
use std::fs;
use std::fs::File;
use std::io::{Read, Write, Seek, SeekFrom};

void fn main() {
    fs::createDirAll("out/logs").unwrap();
    fs::write("out/a.txt", "first line\n").unwrap();            // string, String, u8[], List<u8>
    text := own fs::readToString("out/a.txt").unwrap();

    mut f := own File::options().append(true).open("out/a.txt").unwrap();
    f.writeAll("second line\n".bytes()).unwrap();

    foreach (item in fs::readDir("out").unwrap()) {
        entry := own item.unwrap();
        println("{0} {1}", entry.fileName(), entry.fileType().isDir());
    }
    match (fs::readToString("missing.txt")) {
        Ok(t) => { println("{0}", t); }
        Err(e) => { println("{0} ({1})", e, e.kind()); }   // No such file or directory (os error 2) (NotFound)
    }
}
```

**`std::io`**: `Error` (a move type like Rust's, so functions return `own Result<T, Error>`: `kind()` → `ErrorKind`, `rawOsError()` → `Option<i32>`, `message()` → `Option<string>`; made by `Error::from(kind)`, `Error::new(kind, text)`, `Error::other(text)` (text = `string` or `String`, anything with `AsRef<string>`) or `Error::fromRawOsError(n)`; printed as its own text, or the system's text and `(os error n)`. Difference from Rust: `Error::new` takes only text, not any error value (Rust's `Box<dyn Error>`; Flint has no `dyn` yet)), `ErrorKind` (`NotFound`, `PermissionDenied`, `AlreadyExists`, `NotADirectory`, `IsADirectory`, `DirectoryNotEmpty`, `ReadOnlyFilesystem`, `StorageFull`, `InvalidInput`, `InvalidData`, `UnexpectedEof`, `WriteZero`, `Interrupted`, `Unsupported`, `Other`; for the network `ConnectionRefused`, `ConnectionReset`, `HostUnreachable`, `NetworkUnreachable`, `ConnectionAborted`, `NotConnected`, `AddrInUse`, `AddrNotAvailable`, `NetworkDown`, `BrokenPipe`, `WouldBlock`, `TimedOut`), and the traits anyone can implement:

| Trait | Must write | Gets |
|---|---|---|
| `Read` | `own Result<usize, Error> fn read(mut this, mut u8[] buf)` (0 = the end) | `readExact(mut buf)`, `readToEnd(mut List<u8>)`, `readToString(mut String)` (`InvalidData` for bad UTF-8) |
| `Write` | `this.format(u8[] buf)` → `own Result<usize, Error>`, `flush(mut this)` | `writeAll(buf)` |
| `Seek` | `seek(mut this, SeekFrom pos)` → `own Result<u64, Error>` (`SeekFrom::Start(u64)`, `End(i64)`, `Current(i64)`) | `rewind()`, `streamPosition()` |
| `BufRead` (needs `Read` too) | `fillBuf(mut this)` → `own Result<&u8[], Error>` (bytes already read, empty = the end), `consume(mut this, usize n)` | `readUntil(u8 end, mut List<u8>)`, `readLine(mut String)` → the number of bytes (0 = the end; the line end stays), `lines()` (`own this`): an iterator of `Result<String, Error>` without `\n` and `\r\n` |

**`BufReader<R>`** and **`BufWriter<W>`** (like Rust's, a buffer of 8 KB or `withCapacity(n, …)`) save calls of the system for anything with `Read` / `Write`:

```
foreach (line in BufReader::new(File::open("a.txt").unwrap()).lines()) { println("{0}", line.unwrap()); }

mut out := own BufWriter::new(own File::create("b.txt").unwrap());
out.writeAll("a line\n".bytes()).unwrap();
out.flush().unwrap();          // else the rest is written when `out` ends, but an error is not seen
```

Both have `getRef()`, `getMut()` and `buffer()`, `BufReader` also `intoInner()`. `BufWriter::intoInner()` writes the rest first and gives `Result<W, IntoInnerError<BufWriter<W>>>`: when that fails, `e.error()` says why and `e.intoInner()` gives the writer back.

**`std::fs`**:

| | |
|---|---|
| `File::open(p)`, `File::create(p)`, `File::createNew(p)` | open for reading / create or empty for writing / create, `AlreadyExists` when it exists; `own Result<File, Error>` |
| `File::options()` = `OpenOptions::new()` | `.read(b)`, `.write(b)`, `.append(b)`, `.truncate(b)`, `.create(b)`, `.createNew(b)`, `.open(p)`; options that do not fit together (nothing to read or write, `truncate` without `write`, `create` without writing) give `InvalidInput`, like Rust |
| `File` | `Read`, `Write`, `Seek`, `metadata()`, `setLen(n)`, `syncAll()`, `syncData()`; closes itself (`Drop`) |
| `read(p)` → `List<u8>`, `readToString(p)` → `String`, `write(p, data)` | whole files |
| `copy(from, to)` → `u64`, `rename(from, to)`, `removeFile(p)` | |
| `createDir(p)`, `createDirAll(p)`, `removeDir(p)`, `removeDirAll(p)` | `removeDirAll` deletes a link, not what it points to |
| `readDir(p)` → `ReadDir` | an `Iterator` of `Result<DirEntry, Error>` without `.` and `..`; `DirEntry`: `path()`, `fileName()`, `fileType()`, `metadata()` |
| `metadata(p)`, `symlinkMetadata(p)` → `Metadata` | `isFile()`, `isDir()`, `isSymlink()`, `len()`, `modified()` → `SystemTime`, `permissions().readonly()`, `fileType()` |
| `exists(p)` → `Result<bool, Error>` | `Ok(false)` when nothing is there |

Every path parameter is generic, `P path where P : AsRef<Path>`, so a `string`, `String`, `Path` or `PathBuf` fits; `write` takes `C data where C : AsRef<u8[]>` (also a fixed array `u8[4]`). A function may be called `copy` although `copy` is a keyword (`fs::copy`, any module).

**`std::path`**: `Path` (a copy struct that borrows its text, like `&Path`) and `PathBuf` (owns it; lends itself as `Path` through `Deref`). `Path::new(text)`, `asStr()`, `parent()`, `fileName()`, `fileStem()`, `extension()` (all `Option`), `join(p)`, `withFileName(n)`, `withExtension(e)`, `isAbsolute()`, `isRelative()`, `hasRoot()`, `exists()`, `isFile()`, `isDir()`; `PathBuf::new()`, `PathBuf::from(text)`, `push(p)` (an absolute `p` replaces the path), `pop()`, `setFileName(n)`, `setExtension(e)`, `asPath()`. Parts are separated by `/`, on Windows also by `\` (`C:` starts a drive); `mainSeparator()`. Paths are UTF-8 text (a name in a folder that is not UTF-8 gives `InvalidData`).

**`std::env`** (like Rust's; needs the heap and an operating system):

| | |
|---|---|
| `args()` | an iterator of `String` with the arguments of the program, the first one is the program itself: `foreach (a in env::args().skip(1))`. An argument that is not valid text stops the program. |
| `var(name)` → `own Result<String, VarError>` | an environment variable; `VarError::NotPresent` or `NotUnicode` |
| `vars()` | an iterator of pairs `(String, String)`, as they are at the call |
| `unsafe setVar(name, value)`, `unsafe removeVar(name)` | change the environment of the program; `unsafe` because on systems other than Windows no other thread may read it at that time. A wrong name (empty, with `=`) stops the program. |

**`std::env::consts`**: `OS`, a constant with the name of the system the program is compiled for, in the same words as Rust's: `"windows"`, `"linux"`, `"macos"`, `"android"`, `"freebsd"` …: `const bool ON_WINDOWS = consts::OS == "windows";`. It is made with `cfg(...)` (§5.5).

Arguments are written after `--`: `flint run main.fl -- --host 7777`. `main` still has no parameters.

### 17.12 Time: `Duration`, `SystemTime`

`std::time` has, like Rust: `Duration` (copy; `Duration::new(secs, nanos)`, `fromSecs`, `fromMillis`, `fromMicros`, `fromNanos`, `fromSecsF64`; `asSecs()`, `asMillis()`, `asMicros()`, `asNanos()`, `asSecsF64()`, `subsecMillis()` …, `isZero()`, `checkedAdd`, `checkedSub`, `saturatingSub`; `+`, `-`, `==`, `<`; printed as `1.5s`) and `SystemTime` (the calendar clock: `SystemTime::now()`, `durationSince(earlier)` → `Result<Duration, SystemTimeError>`, `elapsed()`, `checkedAdd`, `checkedSub`, `+`/`-` a `Duration`, comparing; `UNIX_EPOCH`). `Metadata::modified()` gives a `SystemTime`.

---


### 17.13 Hashing: `std::hash`

Like Rust's `std::hash`: `trait Hash { void fn hash<H>(this, mut H state) where H : Hasher; }` – a type feeds its data to a `Hasher`; `trait Hasher` has `finish()` → `u64`, `write(u8[])` and default methods `writeU8` ... `writeU64`, `writeUsize`, `writeI8` ... `writeIsize`, `writeLengthPrefix(n)`, `writeStr(s)`. `DefaultHasher` is SipHash-1-3 like Rust's: `DefaultHasher::new()` (keys 0, 0) gives the same numbers as Rust's `DefaultHasher::new()`, `DefaultHasher::withKeys(k0, k1)`.

`Hash` exists for all integers, `bool`, `char`, `string`, `String` (the same as its text), and arrays, slices, tuples (up to 8), `Option`, `Box` and `List` of hashable values. An own type gets it by `#[derive(Hash)]` (together with a derived `==`) or by hand: feed every field that `==` compares.

```
impl Hash for Point {
    void fn hash<H>(this, mut H state) where H : Hasher {
        this.x.hash(mut state);
        this.y.hash(mut state);
    }
}
```

### 17.14 JSON: `std::json`

Like Rust's `serde_json::Value` (in Rust that is a separate crate, not std). Plain Flint code in `std/json.fl`; the compiler knows nothing about it.

```
use std::json;
use std::json::Value;

mut v := own json::parse("{\"name\": \"Bob\", \"age\": 42, \"tags\": [\"a\"]}").unwrap();
println("{0}", v["name"].asStr().or("?"));      // Bob
println("{0}", v["age"].asI64().or(0) + 1);     // 43
println("{0}", v["missing"].isNull());          // true
v["tags"].push(own Value::text("b"));
v["city"] = own Value::text("Brno");
println("{0}", v);                              // compact JSON
println("{0}", v.toStringPretty());             // two spaces of indentation
```

- `enum Value { Null, Bool(bool), Number(Number), String(String), Array(List<Value>), Object(Map) }`, `type Map = HashMap<String, Value>`, `copy enum Number { PosInt(u64), NegInt(i64), Float(f64) }` (a whole number stays exact, like serde_json).
- `json::parse(text)` → `own Result<Value, json::Error>`; the error has `message()`, `line()`, `column()` (from 1, the column counts bytes) and prints as `expected value at line 1 column 5`. Like serde_json: strict JSON (no trailing commas, no comments), `\uXXXX` with surrogate pairs, at most 128 levels of nesting, a number too big for `u64`/`i64` becomes a float.
- Reading: `v["key"]` and `v[i]` give the value or `null` when it is missing (also on a value of another kind), `get(key)` / `at(i)` give `Option`. `isNull()`, `isBool()`, `isNumber()`, `isString()`, `isArray()`, `isObject()`, `isI64()`, `isU64()`, `isF64()`; `asBool()`, `asI64()`, `asU64()`, `asF64()`, `asNumber()`, `asStr()`, `asArray()`, `asObject()` give `Option` (borrows for text, arrays and objects).
- Building: `Value::Null`, `Value::Bool(true)`, `Value::text("x")`, `Value::int(-5)`, `Value::uint(7)`, `Value::float(2.5)` (NaN and infinity give `null`), `Value::array()`, `Value::object()`, or `Value::Array(own list)` / `Value::Object(own map)`.
- Changing: `push(own v)` (array), `insert(key, own v)` → the old value, `remove(key)`, `getMut(key)`, `atMut(i)`, `asArrayMut()`, `asObjectMut()`; `v["key"] = own x` puts a value under a key (a missing key gets `null` first, `null` becomes an object), `v[i] = own x` replaces an element (an index out of bounds stops the program), like serde_json's `IndexMut`.
- Writing: `println("{0}", v)`, `v.toString()` and `v.toJson()` give compact JSON, `v.toStringPretty()` indented JSON. An object writes its keys in the order they were inserted (like serde_json with `preserve_order`; `remove` moves the last key into the gap). A float is written like serde_json: plain digits with `.0` when it has no fraction (`2.0`, `1000000000000000.0`, `0.00001`), with an exponent when it is very big or small (`1.8446744073709552e19`, `1e-6`).
- `take()` gives the value away and leaves `null` in its place.
- `==` compares values (objects regardless of the order of keys); `Value::default()` is `null`.
- Your own types: `json::toString(v)`, `json::toStringPretty(v)`, `json::fromString<T>(text)` for every type with `Serialize` / `Deserialize` (`#[derive(Serialize, Deserialize)]`, §17.16); `json::toValue(v)` and `json::fromValue<T>(own value)` go through a `Value`, which has both traits too.

### 17.15 Network: `std::net`

Like Rust's `std::net`, written in Flint (`std/net.fl`) over runtime functions `flint_net_*` (§17.5; BSD sockets on Linux/macOS, Winsock on Windows, where programs are linked with `ws2_32`; in the interpreter Rust's `std::net`). It needs the heap and an operating system. Errors are `io::Error` (§17.11), a socket closes itself when its owner ends (`Drop`).

```
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

// a client
mut s := own TcpStream::connect("example.com:80").unwrap();
s.writeAll("GET / HTTP/1.0\r\nHost: example.com\r\n\r\n".bytes()).unwrap();
mut answer := own String::new();
s.readToString(mut answer).unwrap();

// a server
l := own TcpListener::bind("127.0.0.1:8080").unwrap();
foreach (item in l.incoming()) {
    mut client := own item.unwrap();
    client.writeAll("hello\n".bytes()).unwrap();
}                                             // the connection closes here
```

| Type | |
|---|---|
| `TcpStream` | `connect(addr)`, `connectTimeout(socketAddr, duration)`; `Read` and `Write` (they need no `mut`, like Rust's `impl Read for &TcpStream`), `peek(mut buf)`, `shutdown(Shutdown::Read / Write / Both)`, `peerAddr()`, `localAddr()`, `tryClone()`, `setReadTimeout(Option<Duration>)`, `setWriteTimeout`, `readTimeout()`, `writeTimeout()`, `setNodelay(b)`, `nodelay()`, `setTtl(n)`, `ttl()`, `setNonblocking(b)`, `takeError()` |
| `TcpListener` | `bind(addr)` (port 0 = the system chooses a free one), `accept()` → `Result<(TcpStream, SocketAddr), Error>`, `incoming()` (an `Iterator` of `Result<TcpStream, Error>` without end), `localAddr()`, `tryClone()`, `setTtl`, `ttl`, `setNonblocking`, `takeError` |
| `UdpSocket` | `bind(addr)`, `sendTo(buf, addr)`, `recvFrom(mut buf)` → `Result<(usize, SocketAddr), Error>`, `peekFrom`, `connect(addr)` and then `send`, `recv`, `peek`; `localAddr`, `peerAddr`, `tryClone`, timeouts, `setBroadcast`, `setTtl`, `joinMulticastV4(group, interface)` / `V6`, `leaveMulticastV4` / `V6`, `setMulticastLoopV4` / `V6`, `setMulticastTtlV4`, `setNonblocking`, `takeError` |
| `Ipv4Addr`, `Ipv6Addr`, `IpAddr` (`V4` / `V6`) | `Ipv4Addr::new(192, 168, 1, 10)`, `parse(text)`, `localhost()`, `unspecified()`, `broadcast()`, `octets()`, `segments()`, `toBits()`, `fromBits(n)`, `isLoopback()`, `isPrivate()`, `isMulticast()` …, `toIpv6Mapped()`, `toIpv4Mapped()` |
| `SocketAddrV4`, `SocketAddrV6`, `SocketAddr` (`V4` / `V6`) | `SocketAddr::new(ip, port)`, `parse("[::1]:80")`, `ip()`, `port()`, `setIp`, `setPort`, `isIpv4()`, `isIpv6()`; IPv6 also `flowinfo()`, `scopeId()` |

- Addresses are copy types with `==`, `<`, `Hash` and `Printable`; they are read and printed exactly like in Rust.
- `connect`, `bind` and `sendTo` take anything with `trait ToSocketAddrs { own Result<SocketAddrs, Error> fn toSocketAddrs(this); }`: a `string` or `String` `"host:port"` (a name is looked up by the system), a tuple `(host, port)` like `("example.com", 80)` whose host is a `string`, `String`, `IpAddr`, `Ipv4Addr` or `Ipv6Addr`, `SocketAddr`, `SocketAddrV4`, `SocketAddrV6`, a slice `SocketAddr[]`. A name with several addresses: the first that works. Own types can implement it (`SocketAddrs::of(own list)`).
- After a timeout `read` gives the kind `WouldBlock` (on Windows `TimedOut`), like in Rust.
- **Differences from Rust**, mostly because the language does not have the feature yet: `Ipv4Addr::parse(text)` instead of `text.parse()` (no `FromStr`, like `i32::parse`), `Ipv4Addr::localhost()` instead of the constant `Ipv4Addr::LOCALHOST` (the library was written before types could have constants, §9.3), and `toSocketAddrs` always gives the type `SocketAddrs` (Rust: any iterator, `type Iter`).

### 17.16 Values to formats and back: `std::serde`

Like Rust's crate `serde`: a type says what it is made of (`Serialize`) or asks for it when it is read (`Deserialize`), a format has a `Serializer` and a `Deserializer`. Neither knows the other, so every type works with every format. All of it is ordinary Flint code.

```
use std::json;
use std::xml;
use std::heap::{List, String};
use std::serde::{Serialize, Deserialize};

#[derive(Serialize, Deserialize)]
struct Player {
    #[serde(rename = "@id")] u32 id;
    String name;
    Option<i32> age;
    #[serde(default)] List<String> item;
    #[serde(skip)] i32 cached;
}

p := own xml::fromString<Player>("<Player id='7'><name>Jan</name><item>map</item></Player>").unwrap();
println("{0}", own json::toString(p).unwrap());    // {"@id":7,"name":"Jan","age":null,"item":["map"]}
```

Attributes, all in `#[serde(...)]` (an unknown one is an error):

| Attribute | Where | Meaning |
|---|---|---|
| `rename = "x"` | field, variant, struct, enum | the name in the format |
| `default` | field | a missing one is `T::default()` |
| `default = "f"` | field | a missing one is `f()` (a path from this file) |
| `skip` | field, variant | neither written nor read; the field gets its default |

- A missing `Option` field is `None`; another missing field is an error (*"missing field `hp`"*). Fields the struct does not have are ignored, as in serde.
- Enums are "externally tagged", as in serde: in JSON `"Empty"`, `{"Circle": 2.5}`, `{"Line": [1, 2]}`, `{"Rect": {"w": 2.0, "h": 3.0}}`.
- The traits are there for numbers, `bool`, `char`, `String`, `string`, `Option`, `List`, `HashMap`, `HashSet`, `Box`, arrays, tuples and `()`. A field of type `string` borrows from the text that is read, so the value cannot outlive the text; where the text has escapes in it, reading it into a `string` is an error (use `String`), as in serde. Types with named lifetimes (`struct Pair<'a, 'b>`) work the same way: all of them borrow from the text.
- The reading traits have the lifetime of the text, as in serde: `Deserialize<'de>`, `Deserializer<'de>`, `Visitor<'de>`, … (§16.6). An `impl` that keeps nothing of the text leaves it out: `impl Deserialize for Color`.
- By hand: `impl Serialize for T` calls one method of the `Serializer` (`serializer.serializeStr(...)`, `serializeStruct(...)` and then `serializeField`, `end`). `impl Deserialize for T` gives a `Visitor` to the `Deserializer`, which calls the `visit...` method of what it finds. The traits, their methods and the data model are those of serde (in camelCase), in `std::serde::ser` and `std::serde::de`.
- Each format has its own type of error, with `ser::Error` and `de::Error` (`S::Error::custom("...")`).
- `where T : Deserialize, 'static` is Rust's `DeserializeOwned`: a value that borrows nothing from the text.
- Different from serde: `rename_all`, `flatten`, `tag`, `untagged` and `with` are missing.

### 17.17 XML: `std::xml`

The second format over `std::serde`, like Rust's `quick-xml`; plain Flint code in `std/xml.fl`.

```
#[derive(Serialize, Deserialize)]
struct Link { #[serde(rename = "@href")] String href; #[serde(rename = "$text")] String text; }

l := own Link { href = own String::from("flint.dev"), text = own String::from("Flint") };
println("{0}", own xml::toString(l).unwrap());     // <Link href="flint.dev">Flint</Link>
```

- `xml::toString(v)`, `xml::toStringPretty(v)` (elements on lines of their own), `xml::toStringWithRoot("name", v)`, `xml::fromString<T>(text)`; all give a `Result` with `xml::Error` (`line()`, `column()`, printed as `missing field \`name\` at line 2 column 4`).
- The top element is called as the struct (or its `rename`, or the variant of an enum). A number, a text or a map has no name of its own and needs `toStringWithRoot`. When reading, the name of the top element does not matter (for an enum it is the variant).
- A field is an element, `<name>Jan</name>`. A name starting with `@` is an attribute, `$text` is the text of the element itself.
- A list is its element repeated, `<item>a</item><item>b</item>`; an empty one leaves nothing, so it needs `#[serde(default)]` to be read again. A list directly in a list is an error. `None` is left out.
- An enum in a field: `<shape><Circle>2.5</Circle></shape>`, without data `<shape>Empty</shape>` (`<shape><Empty/></shape>` is read too). A map has its keys as names of elements.
- Reading knows comments, CDATA, `<?xml ...?>`, `&lt;` `&gt;` `&amp;` `&quot;` `&apos;` and `&#...;`; a `<!DOCTYPE>` is skipped and its entities are not known. Elements may be 128 deep. Numbers and `bool` may have white space around them, a text is kept as it is. Namespaces are not interpreted: `a:b` is a name like any other.

## 18. Implementation

- The compiler is written in Rust and uses the libraries `logos` (lexer), `chumsky` (parser), `ariadne` (error messages) and `clap` (command line).
- Phases: lexer → module loader (reads the files named by `use`, gives names their module) → parser → checker (names, types, mutability, moves, borrows) → interpreter.
- Tests: `cargo test` runs the examples, the borrowing rules (`tests/borrowing.rs`), the forms of `main` (`tests/main_fn.rs`), tuples, `Result` and conversions (`tests/tuples_results.rs`), loops (`tests/loops.rs`), `copy struct` and plain structs (`tests/copy_struct.rs`), casts (`tests/casts.rs`), arrays, slices and `foreach` (`tests/arrays.rs`), enums (`tests/enums.rs`), `match` with a value and several patterns in one arm (`tests/match_expr.rs`), global variables, `const`, `const fn` and variables set later (`tests/globals.rs`), array lengths computed when compiling (`tests/const_lens.rs`), computed numbers among type arguments (`tests/const_args.rs`), pointers and `unsafe` (`tests/pointers.rs`), generics and traits (`tests/generics.rs`), methods of the same name from several traits and `(x as Trait)` (`tests/same_names.rs`), `#[derive]` and generators (`tests/derive.rs`, `tests/derive_core.rs`), `if const` (`tests/if_const.rs`), `std::serde` and JSON (`tests/serde.rs`), `std::xml` (`tests/xml.rs`), `::` for things of types and names of types (`tests/type_dot.rs`), `Option`, generic enums, methods and traits on enums and default trait methods (`tests/options.rs`), modules, `use`, `pub` and `std` (`tests/modules.rs`), the warning about an unused `use` (`tests/unused_use.rs`), `List`, `Set`, `String<N>` of `std::heapless` and the features behind them (`tests/heapless.rs`), the heap and `Drop` (`tests/heap.rs`), `string` and `String`, `Printable` with `Writer`, formatting in `print` (`tests/strings.rs`), the native compiler and its cache (`tests/native.rs`), `std::term`/`time`/`random` (`tests/runtime.rs`), automatic dereference (`tests/deref.rs`), `std::sync` (`tests/sync.rs`), blocks of their own and `drop` (`tests/blocks.rs`), clean-up and what it borrows (`tests/drop_check.rs`), two-phase borrows (`tests/two_phase.rs`), indexers (`tests/index.rs`), `std::json` and `match (mut x)` (`tests/std_json.rs`).
- `flint run` compiles the program to a native executable (like `cargo run`, see 18.1) and runs it; `flint run --interp` runs it in the **tree-walking interpreter**. When clang or the linker is missing, the build fails, or the program uses something the native compiler cannot do yet, `flint run` prints a note on stderr and runs the program in the interpreter. The heap options `--heap-stats`/`--heap-limit` always use the interpreter.

```
flint run file.fl      check, compile and run (exit code: 0, the value of `i32 fn main()`, or 1 on an error)
flint run --interp file.fl   check and run in the interpreter
flint run --release file.fl  optimized native build
flint run file.fl -- a b     arguments for the program (`std::env::args`, §17.11)
flint check file.fl    only check (exit code 0 or 1; a warning does not change it)
flint build file.fl    compile to a native executable (see 18.1); -o OUT names it
flint run / flint build      without a file: the main file of flint.toml (18.4)
--no-heap              (run, check) `std::heap` cannot be used
--heap-stats           (run, interpreter) heap allocations and frees at the end
--heap-limit BYTES     (run, interpreter) simulate a small heap
```

### 18.1 Native compiler (`flint build`)

- `flint build main.fl` writes LLVM IR as text (one `.ll` per module) into `build/` next to the file, calls the installed `clang` to compile each module to an object file (`clang -c`) and links them into `main` (`main.exe` on Windows). No LLVM library is linked into Flint. `FLINT_CLANG` may name the clang program. On Windows clang needs a linker: Visual Studio Build Tools (MSVC) or MinGW.
- **Incremental:** `build/cache.txt` keeps, for every module, a hash of its source, a hash of its interface (signatures of its functions) and the interface hashes of the modules it `use`s. A module is compiled again only when its source or a file in its `includeStr` / `includeBytes` changed, its `.o` is missing, or a module it uses changed its interface. The whole program is still checked every time; at the end all `.o` files are linked.
- **Supported so far (steps 1–9):** `void fn main()` / `i32 fn main()` (exit code), functions with number/`bool` parameters (`T x` copied, `mut T x` = the caller's variable, call `f(mut x)`) returning a number, `bool` or `void`, recursion, calls also between modules (`module::fn()`); (step 4) structs and `copy struct` with methods (`impl`, `this`/`mut this`/`own this`, `Type::fn()`), struct parameters and results (`own T fn` new value, `T fn` borrow), tuples (`t.0`, `a, b := t;`), fixed arrays incl. 2D, `[v; n]`, indexing with bounds check, `$`, `.len`, slices `a[1..3]`/`a[0..<2]` and slice parameters `i32[]`/`mut i32[]`, slice variables (`i32[] p = list;`), `foreach (x in a)`/`foreach (mut x in a)`, `.copy()`, borrows `v := mut p` and rebinding; (step 5) enums with and without data (`: u8`, default variant, methods in `impl`), `match` (also `_`, short and named patterns), `(Status)n` and `(u8)s`, `==` and `print` of enums without data, `Option<T>` (`Some`/`None`), `Result<T, E>` (`Ok`/`Err`), `try`, `.or()`, `.unwrap()`, `.expect()`, `.isSome()`/`.isNone()`/`.isOk()`/`.isErr()` (the type of `None`/`Ok`/`Err` comes from the place it goes to); (step 6) generic functions, structs and `impl`s, also with number parameters (`Stack<T, usize N>`, `sum<usize N>(i32[N] v)`), type arguments written or found from the values, traits with `impl Trait for`, default methods, `Comparable`/`Equatable` on structs (`<`, `==`); (step 7) pointers in `unsafe`: `&x`, `&mut x`, `&a[i]`, `*p`, writing `*p = v`, `(*p).x`, `(*p)++`, `p + n`, `p - n`, `p++`, `==`/`!=`, fixed addresses `(*const u32)0x4000`, pointer parameters, results and fields (`*mut u8 buf`, `mut *mut u8 slot` with `f(mut p)`), arrays of pointers; (step 8) `string` (text literals, parameters, results, `==`, `<`, `+`), `String` (`String::from`, `append`, `len()`, a `String` lent where a `string` is read), `Box<T>`, `List<T>` (`push`, `pop`, `insert`, `remove`, `clear`, `list[i]`, `list.len()`, slices, `foreach`, `List<T>::of`), `impl Drop`, `x.copy()` with new heap memory, `toString()`, `string::format`, `print`/`panic` with a format text, `Printable` with `Writer`, `T::parse(text)`, `Status::from(n)`, printing and `==` of arrays, tuples, enums with data, `Option` and `Result`; (step 9) `const`, `static`, `static mut` (in `unsafe`), `const fn`, type aliases, global values set before `main` starts (module order), lambdas and functions as values (`f := i32 fn(i32 x) => x * 3;`, function parameters), `std::heapless` (`List<T, N>`, `String<N>`, `Set<E>`, `tryPush` …), `E::count()`, `E::fromIndex(i)`, `e.index()`, unions, `Iterable`/`Sliceable` in `foreach` and slices. Not yet: `? :` with values that own heap memory. Heap memory comes from `malloc`; every owned value is cleaned up where the interpreter cleans it up (end of its block, `return`, `break`, a new value assigned, a value given away is not cleaned up twice), in the same order, so `impl Drop` prints the same. `std::heap` is compiled as its own module (`build/std.heap.o`). Generic code is compiled for each combination of types in every module that uses it (`linkonce_odr`, the linker keeps one copy); all integer types, `f32`, `f64`, `bool`, `char`; local variables (`x := …`, `i32 x = …`, set later, local `const`), `=` and `+=` etc., `++`/`--`, all operators incl. `? :` and short-circuit `&&`/`||`, casts; `if`/`else`, `while`, `do … while`, `for`, `foreach (i in a..b)`, `break`, `continue`, `return`; `print` of a text literal, number or `bool` (same output as `flint run`). Integer overflow and division by zero stop the program with `runtime error: … (at file:line:col)` and exit code 1, like the interpreter. A small C runtime (`build/flint_rt.c`) is compiled once. Everything else is a compile error "… is not yet supported by the native compiler" in `flint build` (`flint run` then uses the interpreter).
- clang is looked for in `FLINT_CLANG`, then on PATH, then (Windows) in `C:\Program Files\LLVM\bin`.
- **Unused code is left out:** every function and value is compiled into its own section (`-ffunction-sections -fdata-sections`) and the linker drops the ones nothing uses (`--gc-sections` on Linux and for chips, `-dead_strip` on macOS, `/OPT:REF` on Windows with MSVC), like Rust and C. So the standard library costs only what the program calls (a `println("x")` program has none of `std::core`'s text methods). Kept even when nothing in the program uses them: `#[unsafe(export)]` functions and statics (C or the chip may call them) and everything with `#[unsafe(section(...))]` (`@llvm.used`, like Rust's `#[used]`). The entry point comes from the linker (`ENTRY(...)` in a linker script). Startup code and interrupt vectors written with `asm(".section ...")` stay when the linker script keeps their section (`KEEP(*(.vectors))`, as in C), and what they jump to stays with them. Text literals share one section and stay.
- **Options:** `--release` compiles with `-O3` into `build/release/`, where small functions are also inlined across modules (default is a debug build `-O0 -g` in `build/`); `--target=<triple>` (e.g. `--target=aarch64-linux-gnu`) compiles for another platform into `build/<triple>/` (clang needs that platform's C library and linker). `-o file` names the program.
- **`flint run`** uses the same build folder and cache; the executable goes into the build folder (`build/main`, `build/release/main`). Each program file other than `main.fl` gets its own folder `build/<name>/` (`flint build` too), so the programs of one folder (like `examples/`) do not compile over each other.

### 18.2 C libraries (`extern "C"`)

Native programs can call functions of C libraries (and of any language that exports C functions, e.g. Rust with `#[no_mangle] pub extern "C" fn` built as a `staticlib`). The interpreter cannot call C (`flint run --interp` stops with a runtime error).

```
extern "C" f64 fn sqrt(f64 x);          // a C function: no body, ends with `;`
extern "C" void fn grow(*mut Pt p, i32 by);
extern "C" *const u8 fn getenv(*const u8 name);

extern "C" struct Pt {                   // fields laid out like the C struct
    i32 x;
    i32 y;
}

void fn main() {
    mut p := own Pt { x = 2, y = 3 };
    mut name := own String::from("HOME");
    unsafe {                             // C code is not checked: calls only inside `unsafe`
        println("{0}", sqrt(2.0));
        grow(&mut p, 10);
        home := own String::fromC(getenv(name.cText()));
    }
}
```

- More declarations can be together in a block: `extern "C" { i32 fn getTime(); pub i32 fn adc_read(i32 pin); }`. `#[proof(trusted)]` before a declaration lets proven functions call it (§8.5).
- Parameters and results: all integer types, `f32`, `f64`, `bool`, pointers (to these types, to `void` or to `extern "C"` structs); result also `void`. Arguments are passed by value: no `mut`/`own` parameters, structs and arrays are passed as pointers (`*const Pt p`, `*mut Pt p`, `&p`, `&mut p`). The C name is the name of the declaration (also inside a module: `extern "C"` in `game/audio.fl` calls the C function `play`, not `game::audio::play`).
- A C function cannot be used as a value (wrap it in a Flint function).
- **Flint functions that C calls** (callbacks, like Rust's `extern "C" fn` with a body): `extern "C" i32 fn byValue(*const void a, *const void b) { ... }` is an ordinary Flint function (checked like any other, works in the interpreter too) that uses C's calling convention, so C can call it. Its parameters and result follow the rules above. As a value its type is a **C function type** `extern "C" i32 fn(*const void, *const void)`, which is a type C knows (a parameter of a C function, a field of an `extern "C"` struct); `extern "C"` in front of a function type belongs to its outermost `fn`, as in a declaration. A Flint function type and a C function type are different types: a lambda or a plain Flint function cannot be given to C. Calling a value of a C function type from Flint needs no `unsafe` (like Rust). The name is not exported to C (C gets the function only as a value), unless it is exported:
- **Attributes** `#[unsafe(...)]` before a top-level function or `static` tell the linker something the compiler cannot check, so (as in Rust 2024) they are always written with `unsafe`. Each attribute is `name` or `name("value")`; one per `#[...]`, several may follow each other. Without `unsafe`, unknown, twice, or before anything else = error.
  - `#[unsafe(export)]` (Rust's `#[unsafe(no_mangle)]`): C sees the item under its plain name, without the module path: `#[unsafe(export)] extern "C" void fn app_main() { ... }` (e.g. the entry point a boot loader or SDK calls, or a function of a library written in Flint), `#[unsafe(export)] static Desc app_desc = ...;`. A function must be `extern "C"` with a body. All exported names share C's one name space: the same name exported twice is an error, and `main` cannot be exported (the native program gives C its own `main`). Flint code uses an exported item as usual; `pub` still decides whether other Flint modules see it.
  - `#[unsafe(section(".iram1"))]` (Rust's `#[unsafe(link_section = "...")]`): the function's code or the static's storage goes into that linker section (needed on microcontrollers: code in RAM, a descriptor the boot loader looks for). Not on `const` (no storage), C functions without a body or generic functions. A static in a section must have a value the native compiler can store as data.
- **Statics as data**: the value of a `static`/`const` made of numbers, `bool`, pointers from addresses, structs, unions, tuples and arrays (`[0; N]`) is stored directly in the program image; other values are set by code that runs before `main`.
- **Assembler** (Rust's `asm!` and `global_asm!`, written without `!`):
  - Inside a function, only in `unsafe`: `asm("add {0}, {1}, {2}", out(reg) r, in(reg) a, in(reg) b);`. Several strings are lines joined with newlines. `{0}`, `{1}` (or `{}` = the next one) stand for the operands, `{{` / `}}` for braces; every operand without a named register must appear in the text. Operands: `in(reg) value`, `out(reg) place` (the place gets the register's value afterwards; it may be a variable without a value yet, `i32 r;`), `lateout(reg) place` (may reuse an input's register), `inout(reg) place`, `const N` (a whole number written into the text). A named register instead of `reg`: `in("a2") x` (then it is not written in the text). Registers hold numbers, pointers and C function values. The code may read and write memory (like Rust without `options(...)`, which Flint does not have yet).
  - Outside functions: `asm(".section .text.start", ".globl _start", "_start:", "  j main");` goes into the object file as it is (startup code, interrupt vectors); `{` and `}` must be doubled.
  - The text is the target's own assembler syntax (on x86 currently AT&T, Rust uses Intel). Only native programs run it; the interpreter reports an error.

```
extern "C" void fn qsort(*mut void base, u64 n, u64 size, extern "C" i32 fn(*const void, *const void) cmp);

extern "C" i32 fn byValue(*const void a, *const void b) {
    unsafe {
        x := *(*const i32)a;
        y := *(*const i32)b;
        return x < y ? -1 : (x > y ? 1 : 0);
    }
}

void fn main() {
    mut i32[5] v = [5, 3, 9, 1, 7];
    unsafe { qsort((*mut void)&mut v, 5, 4, byValue); }
    println("{0}", v);                            // [1, 3, 5, 7, 9]
}
```
- `...` at the end of the parameters: more arguments may follow, like C's `printf`: `extern "C" i32 fn printf(*const u8 fmt, ...);`, `printf(f.cText(), n, 2.5, s.cText())`. The extra arguments are numbers, `bool` or pointers, widened as in C (small integers and `bool` to `int`, `f32` to `double`); text is passed with `cText()`.
- Pointers to nothing, like Rust's `std::ptr`: `use std::ptr;` then `ptr::null<T>()` (a `*const T`) and `ptr::nullMut<T>()` (a `*mut T`); the type may be left out where it is known (`*mut u8 p = ptr::nullMut();`, an argument). `p.isNull()` tells whether a pointer is one (also in the interpreter).
- `ptr::read(p)` gives the value at `p` without taking it out (a bitwise copy, Rust's `ptr::read`), `ptr::write(p, own v)` puts a value there without cleaning up the old one (Rust's `ptr::write`). Only inside `unsafe`: afterwards exactly one of the two copies may be used or cleaned up. `ptr::copy(from, to, count)` moves more values at once, `ptr::dropInPlace(p, count)` cleans them up in their places (§15.10). Like the atomic functions, these are provided by the compiler; everything else is written over them.
- `std::mem` (`use std::mem;`), plain Flint over `ptr::read`/`ptr::write` like in Rust: `mem::swap(mut a, mut b)` exchanges two values, `mem::replace(mut place, own v)` puts `v` there and gives back the old value, `mem::take(mut place)` gives the value back and leaves `T::default()` there (`T : Default`). `mem::forget(own x)` gives a value up without cleaning it up. `ManuallyDrop<T>` and `MaybeUninit<T>`: §15.7.
- **`mem::sizeOf<T>()`** (Rust's `mem::size_of::<T>()`): how many bytes a value of type `T` takes, as `usize`, with the unused bytes that alignment needs, so it is also the distance of two neighbours in an array. No `unsafe`, for every type (`mem::sizeOf<Player>()`, `mem::sizeOf<(u8, i64)>()`), also for a type parameter in generic code. It is a `const fn`: `const usize HEADER = mem::sizeOf<Header>();`; the length of an array too (`u8[mem::sizeOf<Header>()]`, §5.2), but not with a type parameter `T` of generic code, which is also not known in a `const { }` block.
  - The size is the one on the target of the build, also in a `const` (`*const u8` has 4 bytes on an ESP32 and 8 on a PC; `flint run` takes this computer). `usize` has 8 bytes everywhere (§4), so a `string` and a `&u8[]` have 16 bytes on a 32-bit chip as well.
  - What a value only points to is not counted: a `List<u8>` has the same size empty and full.
  - Fields lie in the order they are written and an enum has room for the data of all its variants one after another, so sizes may be larger than in Rust, which orders fields itself and lets variants share their room (`Option<Box<T>>` has 16 bytes on a PC, 8 in Rust).
- **Volatile access** (registers of a chip), like Rust's `p.read_volatile()` / `p.write_volatile(v)`: `unsafe { GPIO_OUT.writeVolatile(1 << 8); u32 v = GPIO_IN.readVolatile(); }`. Each call is exactly one load or store that the optimizer never leaves out, repeats or merges. For numbers, `bool` and pointers; `writeVolatile` needs a `*mut` pointer. Only inside `unsafe`.
- `extern "C" struct` and `extern "C" union` (also with `copy`): fields only numbers, `bool`, pointers, fixed arrays and other `extern "C"` structs and unions, in the C order and alignment.
- Text: `s.cText()` of a `String` gives `*const u8` to its bytes followed by a 0 byte (valid until the `String` changes or is dropped); `String::fromC(p)` (only in `unsafe`) copies C text that ends with a 0 byte into a new `String`.
- Linking (`flint build` and `flint run`): `--link FILE` adds a library (`.a`, `.lib`), an object file (`.o`, `.obj`) or C source (`.c`, compiled by clang); `-l NAME` links a library by name (`-l m` = libm on Linux, `-l foo` = `libfoo.a` / `foo.lib`), `-L DIR` adds a folder where `-l` looks. A Rust library: `crate-type = ["staticlib"]`, `--link target/release/libname.a` (Windows `name.lib`; Rust's standard library may need system libraries, e.g. `-l ws2_32 -l userenv -l ntdll` on Windows).
- Example: `examples/native_c/` (`flint run examples/native_c/main.fl --link examples/native_c/geo.c -l m`).
- Planned: structs by value, C function types in `use c` headers, library names in the source or a project file, a generator of declarations from `.h` files.

### 18.3 Importing C headers (`use c`)

`use c "file.h";` reads a C header with the installed clang and makes a module of what Flint can use from it, so a C library needs no declarations written by hand:

```
use std::ptr;
use c "sqlite3.h" as sql;                // `as` gives the module a name (default: the file name, `sqlite3`)
use c "math.h";

void fn main() {
    mut *mut sql::sqlite3 db = ptr::nullMut();
    mut name := own String::from(":memory:");
    unsafe {
        println("{0}", math::sqrt(2.0));
        if (sql::sqlite3_open(name.cText(), &mut db) == sql::SQLITE_OK) { ... }
    }
}
```

- What is imported: functions (as `pub extern "C"`, called inside `unsafe`), structs and unions (`extern "C" struct`, `extern "C" union` with their fields; one whose fields are not in the header or cannot be used, e.g. bit fields, is a struct without fields: only pointers to it are used). A struct or a union declared inside another one without a name is called after its field: `struct Event { union { int key; } data; }` gives `Event_data`; a member without a name is the field `anon1`, `anon2`… (`Event_anon1`). Types that lie in a union get `impl NoDrop`. Also imported: enum values and object-like `#define` constants of numbers, simple expressions (`(1 << 3)`) and texts (`const`), and `typedef` names of numbers and structs (`pub type uLong = u64;`).
- Types: `char` → `u8` (text is `*const u8`, see `cText()`/`String::fromC`), `int` → `i32`, `long` → `i64` (`i32` on Windows), `size_t` → `u64`, `const T*` → `*const T`, `T*` → `*mut T`, `T**` → `*mut *mut T`, enums → `i32`, function pointers → `*mut void` (pass `ptr::nullMut()` for none).
- Variadic functions (`printf`) are imported with `...`. The Windows C runtime (UCRT) defines `printf` and its relatives only `inline` in `stdio.h`; to use them, ask for the real functions like Rust's `libc` crate does: `defines = ["_NO_CRT_STDIO_INLINE"]` and `libs = ["legacy_stdio_definitions"]` in `[c]` of `flint.toml` (18.4).
- Not imported (with the reason, shown when the name is used): functions with structs or unions by value or `long double`, `static`/`inline` functions, macros with parameters, global variables of the library. Names that start with `_` are left out.
- The header is looked for in the folder of the file, the project folder, folders given with `-I DIR` (`flint run/build/check -I include`, or the environment variable `FLINT_CFLAGS`), and clang's system folders. The library itself is linked as in 18.2 (`-l sqlite3`, `--link file.c`).
- The module is written to `build/c/<name>.fl` (readable, with a list of what was not imported) and made again only when the header or a file it includes changes.
- Tried with `stdio.h`, `math.h`, `string.h`, `pthread.h`, zlib and SQLite. Example: `examples/c_import/` (`flint run examples/c_import/main.fl --link examples/c_import/shapes.c -l m`).
- Planned: libraries in Rust through generated C interfaces.

### 18.4 Project file (`flint.toml`)

A `flint.toml` in the project folder keeps what would otherwise be written as flags every time; `flint run`, `flint build` and `flint check` (and so the VS Code extension) find it in the folder of the file or above it. Without a file name, `flint run` and `flint build` start the project's main file (also from a subfolder).

```toml
[project]
name = "game"                 # name of the executable of `flint build` (default: the main file's name)
main = "main.fl"              # the main file (default: main.fl)

[c]                           # C headers and libraries (18.2, 18.3)
include = ["C:/sqlite"]       # folders for `use c "file.h"` (like -I)
defines = ["SQLITE_THREADSAFE=0"]   # like -D
link = ["sqlite3.lib", "lib/util.c"] # files to link (like --link)
libs = ["m"]                  # libraries by name (like -l)
libDirs = ["C:/sqlite/lib"]   # where `libs` are looked for (like -L)

[target]                      # what `flint build` compiles for (18.5)
triple = "riscv32-unknown-none-elf"  # clang's target (like --target)
flags = ["-march=rv32imc", "-mabi=ilp32"]  # more clang options for the CPU
linkerScript = "esp32c3.ld"   # where code and data go on the chip (-T)

[windows]
console = false               # `flint build`: a program without a console window (default: true)
icon = "game.ico"              # `flint build`: the icon of the program

[modules]                     # module names that stand for files
board = "boards/esp32.fl"     # `use board;` means this file
```

- `[modules]`: `use board;` / `use board::Led;` load the file given for `board` (like renaming a dependency in Cargo.toml), so the same program is built for another board by changing one line. The name is the module's name in the program (`board::Led`). It names one file (no modules inside); `std` cannot be renamed.
- `[target] flags` go to every clang call, compiling and linking. A `#![noStd]` program links with `ld.lld`; a flag `-fuse-ld=...` in `flags` picks another linker instead (e.g. `-fuse-ld=bfd` for the GNU linker of a GCC toolchain).
- `[windows] console = false` is for programs with windows of their own (Rust's `#![windows_subsystem = "windows"]`): Windows opens no console for them. What such a program prints is then not seen, neither is the message of a panic. It changes only `flint build` for Windows; `flint run` keeps the console, so while developing everything is seen, and on other systems it does nothing.
- `[windows] icon = "game.ico"` is the icon of the `.exe`, which Explorer and the taskbar show; the path starts at `flint.toml`. It must be an `.ico` file (it may hold more sizes). It changes only `flint build` for Windows; elsewhere it does nothing.
- Paths are relative to the folder of `flint.toml`. Flags on the command line are added to the values of the file.
- Only this part of TOML is read: `[section]`, `key = "text"`, lists `["a", "b"]` (also over several lines), `#` comments. An unknown section or key is an error with its line, so a typo is not silently ignored.
- Without `flint.toml` everything works as before (the project folder is the nearest folder with `main.fl`).
- Planned: Rust libraries (`[rust]`), `flint add` to fetch a library.

### 18.5 Programs without the standard library (`#![noStd]`)

Like Rust's `#![no_std]` / `#![no_main]`, for microcontrollers without an operating system:

```flint
#![noStd]
#![noMain]

#[panicHandler]
void fn onPanic(PanicInfo info) {     // info.message, info.file, info.line, info.column
    while (true) { }
}

#[unsafe(export)]
extern "C" void fn app_main() { ... }  // the entry point the boot code calls
```

- **Inner attributes** `#![...]` stand at the very start of a file and belong to it (`#[...]` belongs to the item after it).
- **`#![noStd]` in any module**: the module needs nothing beyond `std::core` and other `#![noStd]` modules: its prelude is `std::core`, it cannot `print`, has no heap (`std::heap`, `String`, `Box`, `List`), and may `use` only modules that start with `#![noStd]` themselves (Flint has no crates, so it is marked per file; std's `core`, `fmt`, `mem`, `ptr` and `math` are marked). A program with the standard library may use `#![noStd]` modules.
- **`#![noStd]` in the main file**: the program is built without the C runtime and the C library (`-nostdlib`), as an ELF file (`main.elf`) for the chip (e.g. `espflash flash main.elf`). It needs `#![noMain]` (nothing calls `main`; the program exports its entry point) and exactly one panic handler. Constants and statics must have values that can be data in the image (no code runs before the entry point); a number, a `bool` or a `char` may also come from a `const fn` (`const usize N = mem::sizeOf<Header>();`), which runs when compiling. `flint run` refuses to run it. A tiny freestanding runtime is linked in: panic reporting, `memcpy`/`memmove`/`memset`/`memcmp` (LLVM may call them), division of 64-bit numbers, a lock for wide atomics.
- **Formatted text** works without a heap through `std::fmt::Write` (§16.7): `serial.format("{0} ms\r\n", time)`. `panic(text, values...)` works too; the message is put together in a fixed buffer of 256 bytes and a longer one is cut. Numbers with decimals (`f32`, `f64`) cannot be formatted or parsed here yet, which is a compile error.
- **`#![noMain]`** (only in the main file): no `main` is needed or called.
- **`#[panicHandler] void fn name(PanicInfo info) { ... }`** (Rust's `#[panic_handler]`; not `unsafe`): called on every panic (overflow, bad index, `panic(...)`, `unwrap` of nothing). It must never return (no `return`, end with a loop that never ends). Only in `#![noStd]` programs, exactly one. `PanicInfo` is a struct of `std::core` with `string message`, `string file`, `u32 line`, `u32 column`; **known exception**: the compiler fills in this library type (like Rust's lang item), listed for the revision of such exceptions.
- **Example:** `examples/esp32_blink` blinks an LED on an ESP32 (Xtensa) or ESP32-C3 (RISC-V) without ESP-IDF. `hal.fl` has traits like Rust's `embedded-hal` and `embedded-io` (`OutputPin`, `InputPin`, `Read`, `ReadReady`, `Write`, `Clock`, `DelayNs`), `boards/esp32.fl` and `boards/esp32c3.fl` implement them with registers, and `flint.toml` picks the board (`[modules] board = ...`) and the target. ESP-IDF's bootloader (added by `espflash`) does not clear `.bss`, so the flags include `-fno-zero-initialized-in-bss` and the linker scripts refuse anything in `.bss`. `examples/esp32_reaction` is a reaction time game that uses the same board modules: a button (`InputPin`), text to the computer (`Write`) and time (`Clock`). `examples/esp32_guess` is a guess-the-number game played with the computer's keyboard: `b.serial.format(...)`, `b.serial.readReady()` (is there a byte?), `readLine(&mut buf)` (waits for Enter; a line that is too long or not UTF-8 is an error) and `readTyped(&mut buf)` (the same, but it also shows the typed characters and understands Backspace, because `espflash monitor` does neither). There are no interrupts: the ESP32 keeps 128 received bytes and when more come before the program reads them, they are lost.

### 18.6 Tests: `#[test]` and `flint test`

```
i32 fn damage(i32 force) { return force * 4; }

#[test]
void fn damageGrows() {
    assertEq(damage(3), 12);
}

#[test]
#[shouldPanic(expected = "out of bounds")]
void fn badIndex() { ... }

#[test]
#[ignore = "needs the network"]
void fn download() { ... }

#[test]
Result<void, string> fn reads() { ... }      // Err = the test failed
```

- `#[test]` stands before an ordinary function without parameters that returns `void` or `Result<void, E>` (in general a type with `Termination`, like `main`). A test is in the same file as the code it tries, and sees its private functions too.
- **Outside `flint test` a test is not in the program** (`flint run`, `flint build`), like in Rust. `flint check` and the editor do check tests. `cfg(test)` is `true` in the program with its tests: in `flint test`, and in one of the two checks of `flint check` (§5.6).
- **`flint test`** compiles the project and runs the tests of the main file and of the modules it uses; `main` is not called. Then every file of the folder `tests/` next to the main file, as a program of its own that uses the modules of the project with `use` and sees only what is `pub` in them (like `tests/` of Cargo). The exit code is 0 when all passed.

```
flint test                    all tests of the project (flint.toml)
flint test physics.fl         the tests of one file and of the modules it uses
flint test damage             only tests with "damage" in the name (with the module: physics::damageGrows)
flint test --exact physics::damageGrows
flint test --ignored          only tests with #[ignore]; --include-ignored: all
flint test --list             only write the names
flint test --no-capture       show what the tests print at once, also of passing tests
flint test --test-threads 1   how many tests run at once
flint test --interp           in the interpreter; also --release, --no-heap, -l, -L, --link, -I
```

- What a test prints (`print`, `eprint`, the message of a `panic`, also from threads it started) is shown only when it fails. As in Rust **all tests run in one program, several at once in threads**: a `panic` ends only its test, but the tests share the `static` variables, the environment variables and the current folder. A crash that is not a `panic` (e.g. a write to a wrong address in `unsafe`) ends the whole program; `flint test` then says which tests were running and how many did not start. The same holds in the interpreter (`--interp`); its threads take turns (§17.9).
- A test runs on this computer, also when the project is for a chip: a `#![noStd]` module can be tried this way without the chip (`flint test logic.fl`), as long as it does not touch its registers.

### 18.7 Formatting: `flint fmt`

`flint fmt` gives source files one fixed look, like `cargo fmt`. It changes only spaces, indentation, line breaks and blank lines, never the program. There are no settings.

```
flint fmt                     all .fl files of the project (the folder of flint.toml)
flint fmt main.fl shapes      these files, and all .fl files in these folders
flint fmt --check             change nothing, only list the files that would change (exit code 1 if there are any)
flint fmt -                   the text from stdin to stdout (for editors; --path says where the file is stored)
```

- The folders `build`, `target`, hidden folders and folders with a `flint.toml` of their own (other projects) are left out. Without a `flint.toml` the files or folders must be named.
- **Indentation** is 4 spaces for every open bracket; a statement that goes on on the next line gets 4 more. `{` stands at the end of the line, alone only below a line that starts with `where`, `req` or `ens`.
- **Blocks:** a block written whole on one line stays so (`if (x) { return 1; }`). In any other block every statement, declaration and `match` arm starts its own line. `else` follows the `}` of a block on more lines.
- **Inside a statement** the line breaks of the author stay; long lines are not wrapped and short ones not joined.
- **Comments** stay where they are. Comments behind code that stand below each other in one column keep a common column. At most one blank line in a row stays, and none after `{` or before `}`.
- Line ends (`\n` or `\r\n`) stay as in the first line of the file.
- A file with a mistake in its syntax is reported and left as it is (exit code 1). The result is read again before it is written: it must have the same tokens and comments.

### 18.8 Renaming: `flint rename`

`flint rename` gives a name another one in the whole project. It is made for editors (in VS Code `F2`): it changes no file, it writes the changes as JSON.

- It knows what a name refers to from the same check as `flint check`, so a field, a method and a variable of one name are told apart. Texts and comments stay.
- The project is the main file with its modules and also the files the main file does not use (`tests/`, examples).
- Names that are one go together: a method (constant, type) of a trait in all its `impl`s; a field of a variant and its name in patterns `Rect { w, h } =>`.
- The changed program is checked again before the answer. When the new name is taken, or some name would mean something else than before, `flint rename` says where and changes nothing.
- These stay as they are: names of the standard library (also methods a type has for its traits), names from C and those C calls (`#[unsafe(export)]`), `main`, and modules (a module is called like its file).
- What only the running program sees does not follow, e.g. the names in JSON made by `#[derive(Serialize)]`: they change with the field.

---

## 19. Open questions

1. Shadowing (`x := x + 1;`)
2. Naming conventions (`main` in lower case, PascalCase / snake_case)
3. `struct X(u32)` as a new distinct type (newtype)
4. Integer overflow in release builds
5. Execution model (bytecode, native compilation)
7. Whether method receivers should be marked at the call (`mut list.push(1)`, `own jan.retire()`); now they are not
9. Whether `mut` parameters of simple types (`void fn inc(mut i32 x)`) stay, or are replaced by pointers
10. A null pointer: there is none; a pointer that may be missing is an `Option<*const u8>` (§11.1). Open: whether `Option<*const T>` should be as small as a plain pointer (address 0 meaning `None`, as in Rust) when compiled

---

## 20. Planned, not implemented yet

- Checked number conversions that report a value that does not fit, e.g. `i32.from(x)` → `Result<i32, string>` (a cast `(i32)x` always succeeds)
- More proofs (§8.5): overflow, division by zero, `unwrap`; conditions of loops written by hand; loops and recursion that end; contracts in the standard library and in traits
- Pointers: `p - q`
- String interpolation `$"Score: {x}"` (proposed, not confirmed)
- More of the standard library in `std/` (text functions; a queue / ring buffer and a map with a fixed capacity); `Set<E>` for enums with more than 64 variants; a lazy `iter()` instead of a temporary list
- One type for any closure (Rust's `dyn Fn`), e.g. for a list of different closures
- Generics: generic functions as values, number parameters of enums
- Heap: `Rc` (shared ownership in one thread), a map and a set on the heap, `drop(x)` and plain blocks `{ }` to end a value earlier, calling `mut` methods on elements (`list[0].push(1)`)
- Short forms for `Option` (`T?`, `?.`, `??`) are possible later
- Project file (name, version, dependencies); warnings for private types in `pub` signatures
- Scoped threads, `RwLock`, `Weak`; interrupt safety of `static mut` globals
